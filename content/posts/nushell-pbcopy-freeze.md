+++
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
here (because `pbcopy` reads stdin into the clipboard, so it belongs on the
right). You'll hit the same freeze anytime the right side exits early or
ignores stdin, whether that's a type error (`pbcopy | get foo`), a
subexpression (`let x = (pbcopy | echo hi)`), or just something like
`pbcopy | input`.
{{< /sidenote >}}

## So, why did Nushell freeze?

Before deep-diving into that, I want to set the stage by explaining some Unix internals (which will become helpful later on):

A terminal can only have
[one foreground process group](https://www.gnu.org/software/libc/manual/html_node/Concepts-of-Job-Control.html)
at a time, and only that process group gets keyboard input and signals like Ctrl+C. To run an external command (like `pbcopy`) in an interactive session,
Nushell spawns a child process, places that process in a new process group, and hands control of the terminal over to that
process group with
[`tcsetpgrp`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/tcsetpgrp.html),
which moves the Nushell process out of the foreground process group and into
the background.

Nushell then moves the handle to that child process onto a separate waiter thread that calls
[`waitpid`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/wait.html),
which pauses that thread until the child process exits, so that while `pbcopy` runs in its own process, Nushell's main thread can immediately move on to the rest of the pipeline
(in this case, Nushell's built-in `echo hi` on the right side of our earlier expression).

The backgrounded Nushell process only gets the terminal back when that waiter
thread finishes and drops the handle to the child process.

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
stops a background process that tries to write to or change settings on the
terminal, and `SIGTTIN` stops one that tries to read from it. `SIGTERM` asks a
process to terminate cleanly. `SIGPIPE` terminates a process by default when it
tries to write to a closed pipe.
{{< /sidenote >}}

To draw that prompt and read your next command, Nushell's line editor
(`reedline`) calls
[`tcsetattr`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/tcsetattr.html)
to switch the terminal into raw mode <sup><a href="#raw-mode">(3)</a></sup>.
To keep background jobs from messing with the terminal or stealing keystrokes
from whatever is in the foreground, the kernel normally stops a background
process with `SIGTTOU` <sup><a href="#signals">(2)</a></sup> if it tries to
change terminal settings (and stops background reads with `SIGTTIN`
<sup><a href="#signals">(2)</a></sup>).
However, interactive shells ignore both job-control stop signals at startup so
they never accidentally suspend themselves, since there's usually no parent
shell above them to resume them. In particular,
[`tcsetpgrp`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/tcsetpgrp.html)
counts as changing a terminal setting, so without ignoring `SIGTTOU`, a
backgrounded shell would stop itself the moment it tried to reclaim the terminal
after a child exits. Because `SIGTTOU` is ignored, `reedline`'s `tcsetattr`
request to switch the terminal into raw mode goes through from the background
anyway.

{{< sidenote id="raw-mode" >}}
<sup>(3)</sup> In default *cooked* mode, the kernel buffers input line by line
and handles keys like Backspace and Ctrl+D (`ICANON`), and turns Ctrl+C and
Ctrl+Z into signals (`ISIG`). In *raw* mode, those flags are switched off and
every keypress goes straight to the program itself. See
[Entering raw mode](https://viewsourcecode.org/snaptoken/kilo/02.enteringRawMode.html)
for a walkthrough.
{{< /sidenote >}}

Now we're heading into a bit of a mess, because raw mode switches off `ISIG`
<sup><a href="#raw-mode">(3)</a></sup> (which turns Ctrl+C into `SIGINT`
<sup><a href="#signals">(2)</a></sup> and Ctrl+Z into `SIGTSTP`
<sup><a href="#signals">(2)</a></sup>) and `ICANON`
<sup><a href="#raw-mode">(3)</a></sup> (which handles line-by-line input and
Ctrl+D) for every process sharing that terminal. So instead of
interrupting `pbcopy`, closing its stdin, or suspending it, Ctrl+C, Ctrl+D, and
Ctrl+Z just send raw bytes (`0x03`, `0x04`, and `0x1a`) straight to `pbcopy`'s
stdin (since it still owns the foreground), and `pbcopy` happily sits there
reading them into its buffer.

Meanwhile, on Nushell's side, `reedline` tries to find out where to draw the
prompt by sending `\x1b[6n` (a cursor position query) and reading the terminal's
reply. Earlier,
ignoring `SIGTTOU` let Nushell change terminal settings from the background
anyway. Reading doesn't work like that: the kernel never lets a background
process read from the terminal. Normally it would stop the process with
`SIGTTIN`, but since Nushell ignores `SIGTTIN`, the kernel refuses the read with
an I/O error (`EIO`) instead. The
terminal library underneath (`crossterm`) ignores the error and
retries in a loop (or times out if `pbcopy` eats the reply first, and Nushell
retries the prompt), so now both processes are stuck. Oh no...

```mermaid
sequenceDiagram
    participant Terminal
    participant nu as Nushell (background)
    participant pbcopy as pbcopy (foreground)

    nu->>pbcopy: start pbcopy
    nu->>Terminal: hand control to pbcopy
    Note over nu: echo hi finishes, pipe closes
    nu->>Terminal: switch to raw mode
    Note over Terminal: Ctrl+C, Ctrl+D, Ctrl+Z disabled
    nu->>Terminal: read for next prompt
    Terminal-->>nu: EIO (retries in loop)
    Note over pbcopy: Ctrl+C/D/Z arrive as plain input
```

<br />

BTW: Any external command that sits around without writing to stdout hits the same freeze, like `^sleep 10 | get foo` (you're stuck until the 10 seconds are up). You can try it out yourself on macOS or Linux with any Nushell version under 0.118!

## How I fixed it

At first glance, you might think we could just kill the upstream process when
its pipe closes, or always wait for foreground processes to exit. Both run into
trouble pretty fast.

Killing the upstream process goes against how Unix pipes work: closing a pipe
doesn't send `SIGTERM` <sup><a href="#signals">(2)</a></sup> to that process,
and a command still reading stdin or writing to a file is supposed to finish
unless it hits `SIGPIPE` <sup><a href="#signals">(2)</a></sup> or you cancel it
yourself.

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
running so the last one to exit knew when to hand the terminal back. The main
thread just never waited for that count to hit zero before trying to use the
terminal again. I put that count behind a lock and added a
[`Condvar`](https://doc.rust-lang.org/std/sync/struct.Condvar.html) so the main
thread can sleep until all of those child processes exit. When the last child process handle
drops, `release()` calls
[`tcsetpgrp`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/tcsetpgrp.html)
to hand the terminal back to Nushell and notifies `self.idle` to wake the main
thread up:

```rust
fn release(&self, reset_terminal: bool) {
    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.count = inner.count.saturating_sub(1);
    if inner.count == 0 {
        inner.pgrp = 0;
        if reset_terminal {
            child_pgroup::reset(); // restores tcsetpgrp back to Nushell
        }
        self.idle.notify_all(); // Condvar: wakes up the waiting main thread
    }
}
```

Now pipelines like `pbcopy | echo hi` and `pbcopy | get foo` leave the terminal in cooked mode until you cancel them, meaning they no longer freeze. Yayy!

<small>Thanks for reading! Also a big shoutout to <a href="https://github.com/fdncred">@fdncred</a> for merging <a href="https://github.com/nushell/nushell/pull/19743">my fix</a> in record time.</small>

<small>And by the way, Nushell is awesome! You can check it out <a href="https://www.nushell.sh/">here</a>.</small>