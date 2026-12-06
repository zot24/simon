// Tabs, copy buttons and the docs table-of-contents highlight. The page reads
// fine without this file: every terminal panel is then shown, one after another.

for (const list of document.querySelectorAll('[role="tablist"]')) {
  const tabs = [...list.querySelectorAll('[role="tab"]')];
  const show = (tab) => {
    for (const t of tabs) {
      const on = t === tab;
      t.setAttribute("aria-selected", on);
      t.tabIndex = on ? 0 : -1;
      document.getElementById(t.getAttribute("aria-controls")).hidden = !on;
    }
  };
  list.hidden = false;
  show(tabs[0]);
  list.addEventListener("click", (e) => {
    const tab = e.target.closest('[role="tab"]');
    if (tab) show(tab);
  });
  list.addEventListener("keydown", (e) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!step) return;
    const next = tabs[(tabs.indexOf(document.activeElement) + step + tabs.length) % tabs.length];
    show(next);
    next.focus();
  });
}

// Every code block gets a copy button; lines starting with "$ " lose the prompt,
// and "# comment" lines are kept as they are valid shell.
for (const block of document.querySelectorAll(".code")) {
  const button = document.createElement("button");
  button.className = "copy";
  button.type = "button";
  button.textContent = "copy";
  button.dataset.copyFrom = "pre";
  block.append(button);
}
document.addEventListener("click", async (e) => {
  const button = e.target.closest(".copy");
  if (!button) return;
  const source = button.dataset.copy
    ?? button.parentElement.querySelector(button.dataset.copyFrom ?? "code").innerText;
  const text = source.split("\n").map((l) => l.replace(/^\$ /, "")).join("\n").trim();
  try {
    await navigator.clipboard.writeText(text);
    button.textContent = "copied";
    button.classList.add("done");
    setTimeout(() => { button.textContent = "copy"; button.classList.remove("done"); }, 1400);
  } catch {
    button.textContent = "select + ⌘C";
  }
});

// Docs: mark the section in view in the sidebar.
const links = [...document.querySelectorAll(".toc a")];
if (links.length && "IntersectionObserver" in window) {
  const byId = new Map(links.map((a) => [a.hash.slice(1), a]));
  const seen = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      for (const a of links) a.classList.remove("on");
      byId.get(entry.target.id)?.classList.add("on");
    }
  }, { rootMargin: "-80px 0px -70% 0px" });
  for (const id of byId.keys()) {
    const section = document.getElementById(id);
    if (section) seen.observe(section);
  }
}
