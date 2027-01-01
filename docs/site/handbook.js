(() => {
  const $ = (selector) => document.querySelector(selector);
  const all = (selector) => [...document.querySelectorAll(selector)];
  const root = document.documentElement;
  const reader = $("#reader"),
    chapters = $("#chapters"),
    menu = $(".menu");
  const pages = all("article"),
    links = all("#chapters a");
  const dialog = $("dialog"),
    field = $("dialog input"),
    results = $("#results");
  let current, headings, outline, selectedLink;
  function mark(links, id, kind) {
    for (const a of links) {
      if (a.hash === "#" + id) a.setAttribute("aria-current", kind);
      else a.removeAttribute("aria-current");
    }
  }
  function track() {
    const top = reader.getBoundingClientRect().top + 48;
    const end =
      reader.scrollTop > 0 &&
      reader.scrollTop + reader.clientHeight >= reader.scrollHeight - 2;
    let index = headings.findLastIndex((h) => h.getBoundingClientRect().top <= top);
    if (end) {
      // Several short declarations may share the last screenful.
      const target = headings.findIndex((h) => "#" + h.id === location.hash);
      index = target >= index && target >= 0 ? target : headings.length - 1;
    }
    const link = outline[Math.max(index, 0)];
    if (link === selectedLink) return;
    selectedLink?.removeAttribute("aria-current");
    selectedLink = link;
    link?.setAttribute("aria-current", "location");
  }
  function showMenu(open) {
    chapters.classList.toggle("open", open);
    menu.setAttribute("aria-expanded", String(open));
    reader.inert = $("#pager").inert = open;
    if (open) {
      const selected = chapters.querySelector("[aria-current]");
      (selected.closest("details:not([open])")?.querySelector("summary") || selected).focus();
    }
  }
  function route(focus = true) {
    const target = document.getElementById(location.hash.slice(1));
    const page = target?.closest("article") || pages[0];
    showMenu(false);
    for (const p of pages) p.hidden = p !== page;
    for (const el of all("[data-page]"))
      el.hidden = el.dataset.page !== page.id;
    if (page !== current) {
      current = page;
      headings = [...page.querySelectorAll("h2, .declaration")];
      outline = all("#outline [data-page]:not([hidden]) a");
      $("#outline .group").hidden = outline.length === 0;
      $("#outline").scrollTop = 0;
      mark(links, page.id, "page");
      const selected = chapters.querySelector("[aria-current]");
      if (selected.classList.contains("child")) selected.closest("details").open = true;
      if (
        selected.offsetTop < chapters.scrollTop ||
        selected.offsetTop + selected.offsetHeight >
          chapters.scrollTop + chapters.clientHeight
      ) {
        selected.scrollIntoView({ block: "center" });
      }
      document.title = page.querySelector("h1").textContent + " · Gale";
    }
    const anchor = target?.matches("h2, .declaration") ? target : page.querySelector("h1");
    if (focus) {
      anchor.tabIndex = -1;
      anchor.focus({ preventScroll: true });
    }
    reader.scrollTop = anchor.matches("h2, .declaration")
      ? anchor.getBoundingClientRect().top -
        reader.getBoundingClientRect().top +
        reader.scrollTop -
        24
      : 0;
    track();
  }
  menu.onclick = () => showMenu(!chapters.classList.contains("open"));
  matchMedia("(max-width:800px)").onchange = () => showMenu(false);
  reader.addEventListener("scroll", track, { passive: true });
  window.addEventListener("resize", track);
  window.onhashchange = () => route();
  document.addEventListener("click", (event) => {
    const a = event.target.closest('a[href^="#"]');
    if (!a || event.metaKey || event.ctrlKey || event.shiftKey) return;
    if (dialog.open) dialog.close();
    if (a.hash === "#reader") {
      event.preventDefault();
      showMenu(false);
      reader.focus();
      return;
    }
    if (a.hash === location.hash) {
      event.preventDefault();
      route();
    }
  });
  const index = [];
  for (const page of pages) {
    let entry;
    for (const el of page.children) {
      if (el.matches(".declaration")) {
        index.push({
          id: el.id,
          title: page.querySelector("h1").textContent,
          heading: el.dataset.name,
          text: el.textContent,
        });
      } else if (el.matches("h1,h2")) {
        entry = {
          id: el.id || page.id,
          title: page.querySelector("h1").textContent,
          heading: el.textContent,
          text: "",
        };
        index.push(entry);
      } else if (entry) entry.text += " " + el.textContent.replace(/\s+/g, " ");
    }
  }
  function search() {
    const q = field.value.trim().toLowerCase();
    results.replaceChildren();
    for (const entry of index) {
      const pos = entry.text.toLowerCase().indexOf(q);
      if (
        !q
          ? entry.title !== entry.heading
          : pos < 0 && !entry.heading.toLowerCase().includes(q)
      )
        continue;
      const link = document.createElement("a"),
        detail = document.createElement("small");
      link.href = "#" + entry.id;
      link.textContent = entry.heading;
      const start = Math.max(0, pos - 35);
      detail.textContent =
        entry.title === entry.heading
          ? entry.text.slice(0, 90)
          : entry.title +
            (pos < 0 ? "" : " · " + entry.text.slice(start, start + 95));
      link.append(detail);
      results.append(link);
    }
    if (!results.children.length)
      results.textContent = "No matches. Try a command or a shorter word.";
    results.scrollTop = 0;
  }
  field.oninput = search;
  $(".search").onclick = () => {
    field.value = "";
    search();
    dialog.showModal();
    field.focus();
  };
  field.onkeydown = (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    event.preventDefault();
    results.querySelector("a")?.click();
  };
  document.addEventListener("keydown", (event) => {
    if (dialog.open) return;
    if (event.key === "Escape" && chapters.classList.contains("open")) {
      showMenu(false);
      menu.focus();
    }
    if (
      event.key === "/" &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey
    ) {
      event.preventDefault();
      $(".search").click();
    }
  });
  for (const button of all(".copy")) {
    const code = button.closest("figure").querySelector("code");
    button.setAttribute("aria-live", "polite");
    button.onclick = async () => {
      try {
        await navigator.clipboard.writeText(code.textContent);
        button.textContent = "Copied";
      } catch {
        window.getSelection().selectAllChildren(code);
        button.textContent = "Selected";
      }
      setTimeout(() => (button.textContent = "Copy"), 1600);
    };
  }
  try {
    const saved = localStorage.getItem("gale-theme");
    if (saved === "light" || saved === "dark") root.dataset.galeTheme = saved;
  } catch {}
  $(".theme").onclick = () => {
    const mode =
      root.dataset.galeTheme ||
      (matchMedia("(prefers-color-scheme:dark)").matches ? "dark" : "light");
    root.dataset.galeTheme = mode === "dark" ? "light" : "dark";
    try {
      localStorage.setItem("gale-theme", root.dataset.galeTheme);
    } catch {}
  };
  root.classList.add("js");
  route(false);
})();
