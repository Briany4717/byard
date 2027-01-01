// The home page's controls: copy buttons, tabs, the examples and the theme.
// Everything that moves does it in CSS, on transforms and opacity, so this file
// only sets states. It reads no layout while the page scrolls.

(() => {
  "use strict";
  const spanish = document.documentElement.lang === "es";
  for (const link of document.querySelectorAll(".out a[lang]")) {
    link.addEventListener("click", () => { link.hash = location.hash; });
  }
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const all = (selector, from = document) => [...from.querySelectorAll(selector)];

  // Copy buttons: copy the block they belong to.
  for (const b of all(".copy")) {
    b.addEventListener("click", () => {
      const label = b.querySelector("span");
      navigator.clipboard.writeText(document.getElementById(b.dataset.copy).textContent).then(() => {
        label.textContent = spanish ? "Copiado" : "Copied";
        b.classList.add("done");
        setTimeout(() => { label.textContent = spanish ? "Copiar" : "Copy"; b.classList.remove("done"); }, 1600);
      }).catch(() => { label.textContent = spanish ? "Selecciona y copia" : "Select and copy"; });
    });
  }

  // The bar: the logo comes in once the big name has gone, and the light goes to
  // the link of the section that crosses the upper middle of the window. A link
  // is measured only when the light sets off for it.
  const bar = document.querySelector(".top"), light = bar.querySelector(".light");
  new IntersectionObserver(([e]) => bar.classList.toggle("past", !e.isIntersecting), { rootMargin: "-64px 0px 0px" })
    .observe(document.querySelector(".name"));
  const links = new Map(all("nav a[href^='#']", bar).map((a) => [document.querySelector(a.hash), a]));
  const go = (a) => {
    for (const b of links.values()) {
      b.classList.toggle("here", a === b);
      if (a === b) b.setAttribute("aria-current", "location"); else b.removeAttribute("aria-current");
    }
    if (a && a.offsetWidth) light.style.setProperty("--to", `${a.offsetLeft + a.offsetWidth / 2}px`);
    if (a) {
      const lit = getComputedStyle(reading);
      for (const v of ["--l", "--t"]) light.style.setProperty(v, lit.getPropertyValue(v));
    }
    light.classList.toggle("on", !!(a && a.offsetWidth));
  };
  let reading = null;
  const where = new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (e.isIntersecting) reading = e.target;
      else if (reading === e.target) reading = null;
    }
    go(links.get(reading));
  }, { rootMargin: "-35% 0px -64%" });
  for (const s of links.keys()) where.observe(s);

  // Things that play once, when they first come into view.
  const seen = new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (!e.isIntersecting) continue;
      e.target.classList.add("in");
      seen.unobserve(e.target);
    }
  }, { threshold: 0.45 });
  for (const m of all(".play")) seen.observe(m);

  // A row of tabs: a press or the arrow keys choose one.
  function tabs(list, choose) {
    const select = (i, focus) => {
      list.forEach((t, k) => {
        t.setAttribute("aria-selected", String(k === i));
        t.tabIndex = k === i ? 0 : -1;
      });
      if (focus) list[i].focus({ preventScroll: true });
      choose(list[i], i);
    };
    list.forEach((t, i) => {
      t.addEventListener("click", () => select(i));
      t.addEventListener("keydown", (e) => {
        const to = { ArrowRight: (i + 1) % list.length, ArrowLeft: (i - 1 + list.length) % list.length, Home: 0, End: list.length - 1 }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        select(to, true);
      });
    });
  }

  // Learn byld.
  const steps = document.querySelector(".steps");
  const lessons = all(".lesson");
  tabs(all("[role=tab]", steps), (tab, i) => {
    steps.style.setProperty("--at", i);
    lessons.forEach((l, k) => { l.hidden = k !== i; });
  });

  // Examples: the picture crosses over once the next one is decoded, and the
  // caption and the code follow.
  const stage = document.getElementById("ex-stage");
  const caption = stage.querySelector(".ex-caption");
  const code = document.querySelector(".ex-code");
  const toggle = code.querySelector(".ex-toggle");
  let [front, back] = all(".ex-frame img", stage);
  let turn = 0;
  tabs(all(".ex-strip [role=tab]"), async (pick) => {
    const mine = ++turn, d = pick.dataset;
    pick.scrollIntoView({ block: "nearest", inline: "center", behavior: calm.matches ? "auto" : "smooth" });
    back.src = d.src;
    back.alt = d.alt;
    try { await back.decode(); } catch {}
    if (mine !== turn) return;
    front.classList.remove("on");
    front.alt = "";
    back.classList.add("on");
    [front, back] = [back, front];
    stage.setAttribute("aria-labelledby", pick.id);
    caption.querySelector("h3").textContent = pick.querySelector("span").textContent.replaceAll(" ", "_");
    caption.querySelector("p").textContent = d.desc;
    stage.querySelector("a").href = d.href;
    code.querySelector(".copy").dataset.copy = d.code;
    for (const c of all("code", code.querySelector(".ex-body"))) {
      c.parentElement.hidden = c.id !== d.code;
      c.parentElement.scrollTop = 0;
    }
  });
  const fold = (open) => {
    toggle.setAttribute("aria-expanded", String(open));
    toggle.querySelector(".say span").textContent = spanish
      ? (open ? "Ocultar código" : "Mostrar código")
      : (open ? "Hide code" : "Show code");
    document.getElementById("ex-body").hidden = !open;
  };
  toggle.addEventListener("click", () => fold(toggle.getAttribute("aria-expanded") !== "true"));
  fold(false);

  // Theme: auto follows the system; light and dark are kept in localStorage.
  const root = document.documentElement;
  for (const r of all(".theme input")) {
    r.checked = r.value === (root.dataset.theme || "auto");
    r.addEventListener("change", () => {
      if (r.value === "auto") delete root.dataset.theme; else root.dataset.theme = r.value;
      try {
        if (r.value === "auto") localStorage.removeItem("theme"); else localStorage.setItem("theme", r.value);
      } catch {}
    });
  }
})();
