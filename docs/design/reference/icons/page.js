{
  const ICONS = BYARD_ICONS, $ = (q) => document.querySelector(q), root = document.documentElement;
  const inner = ([ink, lit]) => `<path d="${ink}"/>${lit ? `<path class="drop" d="${lit}"/>` : ""}`;
  const svg = (n, px) => `<svg viewBox="0 0 24 24" width="${px}" height="${px}" aria-hidden="true">${inner(ICONS[n])}</svg>`;
  const groups = Object.entries(BYARD_ICON_GROUPS).map(([g, names]) => [g, names.split(" ")]);
  const names = groups.flatMap(([, n]) => n), second = Object.keys(ICONS).filter((n) => !names.includes(n));
  // What else people call them, for the search.
  const ALSO = { delete: "trash remove bin", edit: "pen pencil write", close: "x cancel dismiss", check: "ok done tick", gear: "settings preferences cog", user: "person account profile", users: "people team", home: "house", folder: "project directory", error: "problem alert", image: "picture photo", mail: "email envelope", chat: "message comment", open: "external link", droplet: "color colour fill", bolt: "energy fast", clock: "time recent", live: "broadcast running", card: "payment credit", cart: "shop buy", contrast: "theme auto", chip: "cpu processor", device: "phone mobile", map: "place", "map-pin": "location place", success: "ok done", save: "disk floppy", package: "box crate", state: "variable", for: "loop repeat", when: "condition if", palette: "shapes components" };
  let now = "folder", px = 32;

  $("#count").textContent = `${names.length} icons on a 24 grid. One line, one drop, and the drop is what lights up.`;
  $(".in svg").innerHTML = inner(ICONS.search);
  const light = (el) => { const r = el.getBoundingClientRect(); return `var(--l${1 + (Math.floor((r.left / innerWidth) * 5) % 5)})`; };

  function show(n) {
    now = n;
    $("#big").innerHTML = inner(ICONS[n]);
    $("#big").setAttribute("aria-label", n);
    $("#big").classList.toggle("on", true);
    $("#name").textContent = n;
    $("#code").textContent = `VectorIcon("icons/${n}.svg") #[size: ${px}]`;
    $("#sizes").innerHTML = [16, 18, 20, 24, 32, 48].map((z) => `<div>${svg(n, z)}<span>${z}</span></div>`).join("");
    $("#states").innerHTML = `<div>${svg(n, 22)}</div><div>${svg(n, 22)}</div><div class="on">${svg(n, 22)}</div>`;
    for (const b of document.querySelectorAll("[data-icon]")) b.setAttribute("aria-pressed", b.dataset.icon === n);
  }
  function list() {
    const q = $("#q").value.trim().toLowerCase(), hit = (n) => !q || n.includes(q) || (ALSO[n] || "").includes(q) || second.some((s) => ICONS[s] === ICONS[n] && s.includes(q));
    $("#all").innerHTML = groups.map(([g, all]) => [g, all.filter(hit)]).filter(([, all]) => all.length).map(([g, all]) => `<h2>${g}</h2><div class="set">${all.map((n) => `<button data-icon="${n}" aria-pressed="${n === now}">${svg(n, px)}<span>${n}</span></button>`).join("")}</div>`).join("") || `<p class="none">No icon has that name.</p>`;
    $("#all").style.setProperty("--z", `${px}px`);
    for (const b of document.querySelectorAll("[data-icon]")) b.style.setProperty("--l", light(b));
  }
  $("#size").innerHTML = [16, 20, 24, 32].map((z) => `<button data-px="${z}" aria-pressed="${z === px}">${z}</button>`).join("");
  $("#rules").innerHTML = [["folder", "One drop", "A solid piece says what the icon is about. It takes the light when the control is on."], ["branch", "Lines melt", "Where two strokes meet they run together, as the shapes of the mark do."], ["clock", "Air round the drop", "A drop that floats keeps 1.45 units clear, so it reads at 16 px."]].map(([n, t, p]) => `<div class="on">${svg(n, 56)}<p><b>${t}</b>${p}</p></div>`).join("");
  const dark = () => (root.dataset.theme ? root.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches);
  const flip = () => { $("#flip").textContent = dark() ? "Light" : "Dark"; };
  $("#flip").onclick = () => { root.dataset.theme = dark() ? "light" : "dark"; flip(); };
  $("#q").oninput = list;
  $("#size").onclick = (e) => { const b = e.target.closest("[data-px]"); if (!b) return; px = +b.dataset.px; for (const x of $("#size").children) x.setAttribute("aria-pressed", x === b); list(); show(now); };
  $("#all").onclick = (e) => { const b = e.target.closest("[data-icon]"); if (b) show(b.dataset.icon); };
  $("#copy").onclick = async () => { try { await navigator.clipboard.writeText($("#code").textContent); $("#copy").textContent = "Copied"; } catch { $("#copy").textContent = "Select it"; } setTimeout(() => { $("#copy").textContent = "Copy"; }, 1400); };
  new MutationObserver(flip).observe(root, { attributes: true, attributeFilter: ["data-theme"] });
  list(); show(now); flip();
}
