(() => {
  const button = document.querySelector(".kudos-button[data-kudos-id]");
  if (!button) return;

  const label = button.querySelector(".kudos-label");
  const countEl = button.querySelector(".kudos-count");

  const endpoint = button.dataset.kudosEndpoint.replace(/\/+$/, "");
  const url = `${endpoint}/${encodeURIComponent(button.dataset.kudosId)}`;

  let currentCount = 0;

  function render(count, voted) {
    currentCount = count;

    const text = voted ? "Kudos given" : "Give kudos";

    countEl.textContent = count;
    label.textContent = text;

    button.disabled = voted;
    button.title = text;
    button.classList.toggle("is-voted", voted);
    button.setAttribute("aria-pressed", String(voted));
    button.setAttribute("aria-label", `${text} (${count})`);
  }

  async function load() {
    try {
      const res = await fetch(url);
      if (!res.ok) return;

      const { count, voted } = await res.json();
      render(count, voted);
    } catch {
      // we can just leave it disabled at this point...
    }
  }

  async function giveKudos() {
    const previousCount = currentCount;
    render(previousCount + 1, true);

    try {
      const res = await fetch(url, { method: "POST" });
      if (!res.ok) {
        render(previousCount, false);
        return;
      }

      const { count, voted } = await res.json();
      render(count, voted);
    } catch {
      render(previousCount, false);
    }
  }

  button.addEventListener("click", giveKudos);
  load();
})();
