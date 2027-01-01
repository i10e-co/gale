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
  let current, headings, outline;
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
    const active = headings
      .filter((h) => end || h.getBoundingClientRect().top <= top)
      .pop();
    mark(outline, active?.id || headings[0]?.id, "location");
  }
  function showMenu(open) {
    chapters.classList.toggle("open", open);
    menu.setAttribute("aria-expanded", String(open));
    reader.inert = $("#pager").inert = open;
    if (open) chapters.querySelector("[aria-current]").focus();
  }
  // Keep bookmarks from the numbered handbook useful after regrouping topics.
  const previous = {
    "first-program": "getting-started--hello-world",
    "getting-started--install-gale": "getting-started--installation",
    "commandline-arguments": "process",
    "values-variables-and-types": "variables",
    "expressions-and-control-flow": "control-flow",
    "ownership-and-inout": "functions--copies",
    "your-own-types": "types",
    "unions-and-match": "control-flow--unions",
    "absent-values-null": "null",
    errors: "errors-and-logging",
    "generics-and-interfaces": "generics",
    closures: "functions--firstclass-functions",
    collections: "built-in-data-types--arrays",
    "modules-and-programs": "modules",
    "pools-and-handles": "pool",
    tasks: "task",
    "safety-at-run-time": "runtime-safety",
    "standard-library-recipes": "library-guide",
  };
  function route(focus = true) {
    const hash = location.hash.slice(1);
    const [oldPage, section] = hash.split("--");
    const fallback = previous[hash] || previous[oldPage];
    const target = document.getElementById(hash) ||
      (fallback && section && document.getElementById(fallback.split("--")[0] + "--" + section)) ||
      (fallback && document.getElementById(fallback));
    const page = target?.closest("article") || pages[0];
    showMenu(false);
    for (const p of pages) p.hidden = p !== page;
    for (const el of all("[data-page]"))
      el.hidden = el.dataset.page !== page.id;
    if (page !== current && outline) mark(outline, "", "location");
    if (page !== current) {
      current = page;
      headings = [...page.querySelectorAll("h2")];
      outline = all("#outline [data-page]:not([hidden]) a");
      $("#outline .group").hidden = outline.length === 0;
      $("#outline").scrollTop = 0;
      mark(links, page.id, "page");
      const selected = chapters.querySelector("[aria-current]");
      if (
        selected.offsetTop < chapters.scrollTop ||
        selected.offsetTop + selected.offsetHeight >
          chapters.scrollTop + chapters.clientHeight
      ) {
        selected.scrollIntoView({ block: "center" });
      }
      document.title = page.querySelector("h1").textContent + " · Gale";
    }
    const anchor = target?.matches("h2") ? target : page.querySelector("h1");
    if (focus) {
      anchor.tabIndex = -1;
      anchor.focus({ preventScroll: true });
    }
    reader.scrollTop = anchor.matches("h2")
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
  $("#outline").addEventListener(
    "wheel",
    (event) => {
      if (event.ctrlKey || !event.deltaY) return;
      const panel = event.currentTarget;
      // On short screens, keep offscreen section links reachable first.
      const remaining =
        panel.scrollHeight - panel.clientHeight - panel.scrollTop;
      if (event.deltaY > 0 ? remaining > 1 : panel.scrollTop > 1) return;
      event.preventDefault();
      const unit =
        event.deltaMode === WheelEvent.DOM_DELTA_PAGE
          ? reader.clientHeight
          : event.deltaMode === WheelEvent.DOM_DELTA_LINE
            ? parseFloat(getComputedStyle(reader).lineHeight)
            : 1;
      reader.scrollBy(0, event.deltaY * unit);
    },
    { passive: false },
  );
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
      if (el.matches("h1,h2")) {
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
