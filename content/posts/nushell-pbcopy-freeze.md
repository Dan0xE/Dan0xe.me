+++
id = "88cd429bb885"
title = "Investigating a Nushell freeze"
date = "2026-12-06T19:30:31+01:00"
description = "And how I ended up fixing it."
draft = false
+++
Recently, I was toying around with Nushell, and I stumbled upon an issue that I couldn't let go of. To start off,
have a look at this innocent-looking expression:

`pbcopy | echo hi` <sup><a href="#pbcopy">(1)</a></sup>

Having typed this and not thinking much of it, I hit Enter - then waited, and waited, and then began to notice that Nushell
suddenly became unresponsive and unwilling to listen to my desperate attempts to cancel the command by smashing Ctrl+C.
I wasn't sure if that was a bug, so I dug into Nushell's source to see what was going on.

{{< sidenote id="pbcopy" >}}
<sup>(1)</sup> I'm aware that `pbcopy` is on the wrong side of the pipe
here (because `pbcopy` reads stdin into the macOS clipboard, so it belongs on
the right). You'll hit the same freeze anytime the right side exits early or
ignores stdin, whether that's a runtime error (`pbcopy | get foo`), a
subexpression (`let x = (pbcopy | echo hi)`), or just something like
`pbcopy | input`.
{{< /sidenote >}}

## So, why did Nushell freeze?

Before deep-diving into that, I want to set the stage by explaining some Unix internals (which will become helpful later on):

A terminal can only have
[one foreground process group](https://www.gnu.org/software/libc/manual/html_node/Concepts-of-Job-Control.html)
at a time, and only that process group is allowed to read keyboard input and receives signals like Ctrl+C. To run an external command (like `pbcopy`) in an interactive session,
Nushell spawns a child process, places that process in a new process group, and hands control of the terminal over to that
process group with
[`tcsetpgrp`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/tcsetpgrp.html),
which makes Nushell's own process group a background group instead.

Nushell then moves the handle to that child process onto a separate waiter
thread that calls
[`waitpid`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/wait.html)
and pauses until the child process exits or is suspended. While `pbcopy` runs in
its own process, Nushell's main thread immediately moves on to the rest of the
pipeline (in this case, Nushell's built-in `echo hi` on the right side of our
earlier expression).

The backgrounded Nushell process only gets the terminal back when that waiter
thread finishes and drops its handle to the child process.

Here's where `pbcopy | echo hi` starts to go sideways. Unlike a command that
reads from its stdin and naturally waits for the left side of the pipe to
finish, `echo hi` doesn't read from the pipe at all. It returns `hi` right away,
so Nushell's main thread closes the reading end of the pipe connecting
`pbcopy`'s stdout to `echo hi`'s stdin while `pbcopy` is still running.

Normally, closing the reading end of a pipe while the upstream command (the left
side) is still running is fine: the next time that command tries to write into
the pipe (which now has no reader on the other end), the kernel kills it with
`SIGPIPE` <sup><a href="#signals">(2)</a></sup>. Once that child process exits,
the waiter thread holding its handle finishes, drops the handle, and hands the
terminal back to Nushell.

The problem is that `pbcopy` only reads stdin from the terminal until it hits
EOF and never writes anything into the pipe connecting it to `echo hi`, so
`SIGPIPE` never fires and `pbcopy` just stays alive. Because `echo hi` has
already returned and Nushell doesn't check whether the waiter thread is done,
the main thread considers the pipeline finished and moves on to draw the next
prompt, even though `pbcopy` is still alive and owns the terminal.

{{< sidenote id="signals" >}}
<sup>(2)</sup> Quick Unix signals recap: `SIGINT` interrupts a foreground
process (Ctrl+C). `SIGTSTP` suspends a foreground process (Ctrl+Z). `SIGTTOU`
stops a background process that tries to change terminal settings (or write to
the terminal, when background-output blocking is enabled via
[`stty tostop`](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/stty.html)). `SIGTTIN` stops a background process
that tries to read from the terminal. `SIGPIPE` terminates a process by default when it tries to write
to a closed pipe.
{{< /sidenote >}}

To draw that prompt and read your next command, Nushell's line editor
(`reedline`) asks its underlying terminal library (`crossterm`) to switch the
terminal into raw mode <sup><a href="#raw-mode">(3)</a></sup>, which calls
[`tcsetattr`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/tcsetattr.html)
under the hood.
To keep background jobs from messing with the terminal or stealing keystrokes
from whatever is in the foreground, the kernel normally stops a background
process with `SIGTTOU` when it tries to
change terminal settings, and with `SIGTTIN`
when it tries to read from the terminal.
However, interactive shells ignore job-control stop signals (`SIGTSTP`,
`SIGTTIN`, and `SIGTTOU`) at startup so the kernel never suspends them while
they're managing the terminal. Because `SIGTTOU` is ignored, `crossterm`'s
`tcsetattr` request to switch the terminal into raw mode goes through from the
background anyway (the same goes for `tcsetpgrp` when Nushell takes the terminal
back).

{{< sidenote id="raw-mode" >}}
<sup>(3)</sup> In default *cooked* mode, the kernel buffers input line by line
and handles keys like Backspace and Ctrl+D (`ICANON`), and turns Ctrl+C and
Ctrl+Z into signals (`ISIG`). In *raw* mode, those flags are switched off and
every keypress goes straight to the program itself. See
[Entering raw mode](https://viewsourcecode.org/snaptoken/kilo/02.enteringRawMode.html)
for a walkthrough.
{{< /sidenote >}}

Now we're heading into a bit of a mess, because raw mode switches off `ISIG`
(which turns Ctrl+C into `SIGINT` and Ctrl+Z into `SIGTSTP`) and `ICANON` (which
handles line-by-line input and Ctrl+D) for every process sharing that terminal. So instead of
interrupting `pbcopy`, signaling EOF, or suspending it, Ctrl+C, Ctrl+D, and
Ctrl+Z just send raw bytes (`0x03`, `0x04`, and `0x1a`) straight to `pbcopy`'s
stdin (since it still owns the foreground), and `pbcopy` happily sits there
reading them into its buffer.

Meanwhile, on Nushell's side, `reedline` tries to find out where to draw the
prompt by asking for the cursor position through `crossterm`'s
`cursor::position()`, which sends `\x1b[6n` and reads the terminal's reply.
Earlier, ignoring `SIGTTOU` let Nushell change terminal settings from the
background anyway. Reading doesn't work like that: the kernel never lets a
background process read from the terminal. Normally it would stop the process
with `SIGTTIN`, but since Nushell ignores `SIGTTIN`, the kernel refuses
`crossterm`'s read for that reply with an I/O error (`EIO`) instead. Inside that
same call, `crossterm` ignores
the error and retries in a loop. Even if `pbcopy` eats the reply first and the query times out, `reedline`
just falls back, draws the prompt anyway, and sits waiting for keystrokes that
`pbcopy` keeps swallowing. Either way, both processes are now stuck. Oh no...

```diagram
title: "`pbcopy | echo hi`"
border: true
participants:
  - id: term
    label: Terminal
    state: cooked
  - id: nu
    label: Nushell
    state: foreground
  - id: pbcopy
    label: pbcopy
    hidden: true
steps:
  - show: [pbcopy]
    highlight: [nu, pbcopy]
    state:
      pbcopy: running
    event:
      from: nu
      to: pbcopy
      label: "start pbcopy"
      tone: accent
  - highlight: [term, pbcopy]
    state:
      nu: background
      pbcopy: { value: foreground, tone: accent }
    event:
      from: nu
      to: term
      label: "hand control to pbcopy"
      tone: accent
  - highlight: [nu]
    event:
      kind: note
      over: nu
      label: "echo hi finishes and its pipe closes"
      tone: neutral
  - highlight:
      - { id: term, tone: hot }
    state:
      term: { value: "raw (no Ctrl+C/D/Z)", tone: hot }
    event:
      from: nu
      to: term
      label: "switch to raw mode"
      tone: hot
  - highlight: [nu]
    event:
      from: nu
      to: term
      label: "read for next prompt"
      tone: accent
  - highlight:
      - { id: nu, tone: hot }
    state:
      nu: { value: "stuck (EIO)", tone: hot }
    event:
      kind: dashed
      from: term
      to: nu
      label: "EIO (retries in loop)"
      tone: hot
      loop: true
  - highlight:
      - { id: pbcopy, tone: hot }
    state:
      pbcopy: { value: "reads 0x03, 0x04, 0x1a", tone: hot }
    event:
      from: term
      to: pbcopy
      label: "Ctrl+C/D/Z arrive as plain input"
      tone: hot
```

BTW: Any external command that sits around without writing to stdout hits the same freeze when the right side doesn't read from the pipe, like `^sleep 10 | get foo` (you're stuck until the 10 seconds are up). You can try it out yourself on macOS or Linux, for example with Nushell 0.117.0 (the fix is already on `main`)!

## How I fixed it

At first glance, you might think we could just kill the upstream process when
its pipe closes, or always wait for foreground processes to exit. Both run into
trouble pretty fast.

Killing the upstream process goes against how Unix pipes work. Closing the
reading end of a pipe isn't meant to cancel the upstream process, and doesn't
send any signal on its own. The upstream process only gets killed by
`SIGPIPE` if it tries to write into that
closed pipe. If it's doing something else instead, like reading stdin or writing to a file, it never triggers `SIGPIPE` and is expected
to finish on its own (unless you cancel it yourself). That's also what `bash`
and `zsh` do: they wait for every process in a pipeline, so `pbcopy | echo hi`
prints `hi` and waits in cooked mode until you hit Ctrl+C or Ctrl+D.

Always waiting for foreground processes to exit doesn't work either. If Nushell
waited for the upstream process whenever it dropped its handle to a pipe (for
example, right after wiring one external command's output into the next), two
external commands piped together couldn't run at the same time. And if Nushell
waited before *any* command entered raw mode, it would break Nushell's
interactive TUI and `input list`, which sit in raw mode while streaming live
output from commands like `tail -f`.

So instead, I only made Nushell wait where it actually needs the terminal back,
like before drawing the next prompt after a command finishes. Built-ins that
enter raw mode in the middle of a pipeline (like `input` or `term query`) need a
bit more care: if they waited for *every* foreground process, they could
deadlock with another command in the same pipeline that's waiting on their
output. So
those only wait for the direct upstream child process whose pipe they dropped.

Nushell was already counting how many foreground child processes were still
running so the last waiter thread to finish knew when to hand the terminal back. The main
thread just never waited for that count to hit zero before trying to use the
terminal again. I put that count behind a lock and added a
[`Condvar`](https://doc.rust-lang.org/std/sync/struct.Condvar.html) so the main
thread can sleep until all of those child processes exit or are suspended. When
the last waiter thread drops its handle to the child process, `release()` calls
`child_pgroup::reset()`, which wraps
[`tcsetpgrp`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/tcsetpgrp.html),
to hand the terminal back to Nushell. It only does that when `reset_terminal` is
true, meaning the child process had been given the terminal in an interactive
session. Either way, it then notifies `self.idle` to wake the main thread up:

```rust
fn release(&self, reset_terminal: bool) {
    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.count = inner.count.saturating_sub(1);
    if inner.count == 0 {
        inner.pgrp = 0;
        if reset_terminal {
            child_pgroup::reset(); // hands the terminal back to Nushell (tcsetpgrp)
        }
        self.idle.notify_all(); // Condvar: wakes up the waiting main thread
    }
}
```

Now pipelines like `pbcopy | echo hi` and `pbcopy | get foo` leave the terminal in cooked mode until you cancel them, meaning they no longer freeze. Yayy!

So what started as putting `pbcopy` on the wrong side of a pipe ended up being a
fun look at how Unix terminals actually work. It also gave me the chance to
contribute to my favorite shell. Thanks for reading!

<small>Also a big shoutout to <a href="https://github.com/fdncred">@fdncred</a> for merging <a href="https://github.com/nushell/nushell/pull/19743">my fix</a> in record time.</small>

<small>And by the way, Nushell is awesome! You can check it out <a href="https://www.nushell.sh/">here</a>.</small>