// The sample project: three files of views that are really drawn and really
// written, so an edit shows in both, and two files that are only read.
{
  let last = 0;
  const E = (kind, attrs = {}, kids = []) => ({ id: `e${++last}`, kind, attrs, kids });
  const text = (say, attrs) => E("Text", { say, ...attrs });

  const files = [
    {
      path: "src/dashboard.byd", views: [
        { name: "Totals", note: "What the first screen opens with.", params: [], root: E("Row", { gap: 12 }, [
          E("Tile", { value: '"48,210 kr"', label: '"Stock value"' }),
          E("Tile", { value: '"312"', label: '"Products"' }),
          E("Tile", { value: '"4"', label: '"Out of stock"' }),
        ]) },
        { name: "Tile", note: "A number with its name under it.", params: [["value", "Str"], ["label", "Str"]], root:
          E("Column", { gap: 2, px: 18, py: 14, radius: 18, bg: "card", grow: 1 }, [
            text("value", { size: 22, weight: "semibold", color: "ink" }),
            text("label", { size: 13, color: "ink2" }),
          ]) },
      ],
      previews: [
        { name: "totals", view: "Totals", args: {}, size: [480, 88] },
        { name: "stock value", view: "Tile", args: { value: "48,210 kr", label: "Stock value" }, size: [200, 84] },
      ],
    },
    {
      path: "src/main.byd", views: [
        { name: "Main", note: "The window.", params: [], vars: [["title", '"Stockroom"']], root: E("Column", { gap: 12, px: 24, py: 24 }, [
          text("title", { size: 26, weight: "semibold", color: "ink" }),
          E("Totals", {}),
          E("ProductRow", { name: '"Door hinge, brass"', place: '"Shelf B-12"', count: "48" }),
          E("ProductRow", { name: '"Drawer slide, 450 mm"', place: '"Shelf C-03"', count: "6" }),
          E("ProductRow", { name: '"Oak panel"', place: '"Yard, bay 2"', count: "31" }),
        ]) },
      ],
      previews: [{ name: "Main", view: "Main", args: { title: "Stockroom" }, size: [528, 420], made: true }],
    },
    {
      path: "src/parts.byd", views: [
        { name: "ProductRow", note: "One product of a list.", params: [["name", "Str"], ["place", "Str"], ["count", "Int"]], root:
          E("Row", { gap: 12, px: 18, py: 12, radius: 18, bg: "card", align: "center" }, [
            E("Column", { gap: 2, grow: 1 }, [
              text("name", { size: 15, weight: "semibold", color: "ink", wrap: false }),
              text("place", { size: 13, color: "ink2" }),
            ]),
            E("StockTag", { count: "count" }),
          ]) },
        { name: "StockTag", note: "How many are left.", params: [["count", "Int"]], root:
          E("Row", { px: 12, py: 4, radius: 14, bg: "greenSoft" }, [
            text('"{count} left"', { size: 13, weight: "semibold", color: "green", wrap: false }),
          ]) },
      ],
      previews: [
        { name: "in stock", view: "ProductRow", args: { name: "Door hinge, brass", place: "Shelf B-12", count: 48 }, size: [340, 68] },
        { name: "a long name", view: "ProductRow", args: { name: "Drawer slide, soft close, 450 mm", place: "Shelf C-03", count: 6 }, size: [260, 68] },
        { name: "none left", view: "ProductRow", args: { name: "Oak panel", place: "Yard, bay 2", count: 0 }, size: [340, 68] },
        { name: "few", view: "StockTag", args: { count: 6 }, size: [66, 26] },
        { name: "many", view: "StockTag", args: { count: 1280 }, size: [92, 26] },
      ],
    },
    { path: "src/stock.rs", source: `//! What the screens ask for.

use byard::prelude::*;

pub struct Stock {
    path: PathBuf,
}

#[byard_controller]
impl Stock {
    /// Every product, by name.
    pub async fn products(&self) -> Result<Vec<Product>, StockError> {
        let text = fs::read_to_string(&self.path).await?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Takes \`count\` of a product off its shelf.
    pub async fn take(&self, id: u64, count: i64) -> Result<i64, StockError> {
        let left = self.change(id, -count).await?;
        Ok(left)
    }
}
` },
    { path: "byard.toml", source: `[project]
name = "stockroom"
entry = "src/main.byd"
edition = "2027"

[theme.color.light]
paper = "#F2F4F6"
card = "#FFFFFF"
ink = "#14181D"
ink2 = "#56606D"
green = "#0F7A4A"
green_soft = "#DCF3E6"

[theme.color.dark]
paper = "#15191F"
card = "#20262E"
ink = "#EEF1F5"
ink2 = "#A9B2BE"
green = "#63D29A"
green_soft = "#1D3A2C"
` },
  ];

  const tokens = {
    light: { paper: "#f2f4f6", card: "#ffffff", ink: "#14181d", ink2: "#56606d", green: "#0f7a4a", greenSoft: "#dcf3e6", amber: "#8a5200", amberSoft: "#fbeccf" },
    dark: { paper: "#15191f", card: "#20262e", ink: "#eef1f5", ink2: "#a9b2be", green: "#63d29a", greenSoft: "#1d3a2c", amber: "#ffc069", amberSoft: "#3d2f17" },
  };

  const has = { Row: 1, Column: 1, Box: 1 };
  const viewOf = (name) => { for (const f of files) for (const v of f.views || []) if (v.name === name) return { v, f }; return null; };
  // Every element of a view, with the one above it.
  function walk(e, fn, up = null, depth = 0) { fn(e, up, depth); for (const k of e.kids) walk(k, fn, e, depth + 1); }
  function find(id) {
    let found = null;
    for (const f of files) for (const v of f.views || []) walk(v.root, (e, up) => { if (e.id === id) found = { e, up, v, f }; });
    return found;
  }

  const escape = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
  const value = (expr, args) => {
    const s = String(expr);
    if (s.startsWith('"')) return s.slice(1, -1).replace(/\{(\w+)\}/g, (_, n) => args[n] ?? "");
    return args[s] ?? s;
  };

  // An element as the app would draw it. Inside another view of the project it
  // belongs to that view's call, which is what a press on it chooses.
  const WEIGHT = { regular: 400, medium: 500, semibold: 600, bold: 700 };
  const SIDE = { start: "flex-start", center: "center", end: "flex-end", stretch: "stretch", between: "space-between" };
  function draw(e, args, scheme, own = "", depth = 0) {
    const a = e.attrs, c = tokens[scheme], id = own || e.id, css = [];
    const other = viewOf(e.kind);
    if (other) {
      if (depth > 8) return "";
      const given = {};
      for (const [n] of other.v.params) given[n] = value(a[n] ?? "", args);
      return draw({ ...other.v.root, attrs: { ...other.v.root.attrs, ...(a.grow != null && { grow: a.grow }) } }, given, scheme, id, depth + 1);
    }
    if (a.px || a.py) css.push(`padding:${a.py || 0}px ${a.px || 0}px`);
    if (a.radius) css.push(`border-radius:${a.radius}px`);
    if (a.bg) css.push(`background:${c[a.bg]}`);
    if (a.grow) css.push("flex:1 1 0");
    if (a.width) css.push(`width:${a.width}px;flex:none`);
    if (a.height) css.push(`height:${a.height}px`);
    if (a.opacity != null) css.push(`opacity:${a.opacity}`);
    if (a.border) css.push(`box-shadow:inset 0 0 0 1px ${c[a.border]}`);
    if (e.kind === "Text") {
      css.push(`font:${WEIGHT[a.weight] || 400} ${a.size || 16}px/${Math.round((a.size || 16) * 1.36)}px var(--sans);color:${c[a.color || "ink"]}`);
      if (a.wrap === false) css.push("white-space:nowrap;overflow:hidden");
      return `<div data-el="${id}" data-say style="${css.join(";")}">${escape(value(a.say, args))}</div>`;
    }
    if (e.kind === "Button") {
      css.push(`font:600 14px/20px var(--sans);color:${c[a.color || "ink"]};align-self:flex-start;white-space:nowrap`);
      return `<div data-el="${id}" style="${css.join(";")}">${escape(value(a.say, args))}</div>`;
    }
    if (e.kind === "Box" && !e.kids.length && !a.height) css.push("min-height:24px;min-width:24px");
    css.push(`display:flex;flex-direction:${e.kind === "Row" ? "row" : "column"}`);
    if (a.gap) css.push(`gap:${a.gap}px`);
    if (a.align) css.push(`align-items:${SIDE[a.align]}`);
    if (a.justify) css.push(`justify-content:${SIDE[a.justify]}`);
    return `<div data-el="${id}" style="${css.join(";")}">${e.kids.map((k) => draw(k, args, scheme, own, depth + 1)).join("")}</div>`;
  }

  // ---- The same model, as byld.
  const token = (n) => `t.${n}`;
  function attrs(e) {
    const a = e.attrs, out = [];
    if (a.gap != null) out.push(`gap: ${a.gap}`);
    if (a.px != null || a.py != null) out.push((a.px || 0) === (a.py || 0) ? `p: ${a.px || 0}` : `p: (horizontal: ${a.px || 0}, vertical: ${a.py || 0})`);
    if (a.radius != null) out.push(`radius: ${a.radius}`);
    if (a.bg) out.push(`bg: ${token(a.bg)}`);
    if (a.border) out.push(`border: ${token(a.border)}`);
    for (const n of ["size", "weight"]) if (a[n] != null) out.push(`${n}: ${a[n]}`);
    if (a.color) out.push(`color: ${token(a.color)}`);
    for (const n of ["align", "justify", "width", "height", "opacity", "grow", "wrap"]) if (a[n] != null) out.push(`${n}: ${a[n]}`);
    return out;
  }
  function write(e, depth, out) {
    const pad = "    ".repeat(depth), other = viewOf(e.kind), a = attrs(e);
    let head = e.kind;
    if (other) head += `(${other.v.params.map(([n]) => `${n}: ${e.attrs[n]}`).join(", ")})`;
    else if (e.attrs.say != null) head += `(${e.attrs.say})`;
    const open = has[e.kind] ? " {" : "";
    const put = (s) => out.push({ text: s, el: e.id });
    if (other) { put(pad + head); return; }
    const one = `${pad}${head}${a.length ? ` #[${a.join(", ")}]` : ""}${open}`;
    if (one.length <= 88) put(one);
    else { put(`${pad}${head} #[`); for (const s of a) put(`${pad}    ${s},`); put(`${pad}]${open}`); }
    for (const k of e.kids) write(k, depth + 1, out);
    if (open) put(`${pad}}`);
  }
  function code(f) {
    if (f.source) return f.source.replace(/\n$/, "").split("\n").map((text) => ({ text }));
    const out = [], q = (v) => (typeof v === "string" ? `"${v}"` : v);
    for (const v of f.views) {
      if (out.length) out.push({ text: "" });
      out.push({ text: `// ${v.note}` });
      out.push({ text: `View ${v.name}(${v.params.map(([n, t]) => `${n}: ${t}`).join(", ")}) {`, view: v.name });
      out.push({ text: "    inject Theme as t" }, ...(v.vars || []).map(([n, x]) => ({ text: `    var ${n} = ${x}` })), { text: "" });
      write(v.root, 1, out);
      out.push({ text: "}" });
    }
    for (const p of f.previews) if (!p.made) {
      out.push({ text: "" });
      out.push({ text: `preview "${p.name}" #[size: (${p.size.join(", ")})] { ${p.view}(${Object.entries(p.args).map(([n, v]) => `${n}: ${q(v)}`).join(", ")}) }`, preview: p.name });
    }
    return out;
  }

  // A line in its colours.
  const BYLD = /(\/\/.*)|("(?:[^"\\]|\\.)*")|(#\[|[\[\](){},.:=>?+\-*/|&]+)|\b(View|preview|inject|as|var|let|when|for|in|match|else|true|false|none)\b|\b([A-Z]\w*)\b|\b(\w+)(?=:)|\b(0x[0-9a-fA-F]+|\d+(?:\.\d+)?)\b/g;
  const RUST = /(\/\/.*)|("(?:[^"\\]|\\.)*")|(#\[\w+\]|[\[\](){},.:=>?&;<\-]+)|\b(use|pub|struct|impl|async|await|fn|let|self)\b|\b([A-Z]\w*)\b|()\b(\d+)\b/g;
  const TOML = /(#(?![0-9A-F]{6}).*)|("[^"]*")|([=])|(\[[\w.]+\])|()\b(\w+)(?= =)|\b(\d+)\b/g;
  function paint(line, path) {
    const re = path.endsWith(".rs") ? RUST : path.endsWith(".toml") ? TOML : BYLD, cls = ["d", "s", "d", "k", "n", "a", "u"];
    let out = "", at = 0;
    for (const m of line.matchAll(re)) {
      const g = m.slice(1).findIndex((x) => x);
      if (g < 0) continue;
      const hex = path.endsWith(".toml") && /^"#[0-9A-F]{6}"$/.test(m[0]) ? `<b class="swatch" style="background:${m[0].slice(1, -1)}"></b>` : "";
      out += `${escape(line.slice(at, m.index))}${hex}<span class="${cls[g]}">${escape(m[0])}</span>`;
      at = m.index + m[0].length;
    }
    return out + escape(line.slice(at));
  }

  window.MODEL = { E, files, tokens, has, viewOf, walk, find, draw, code, paint, escape };
}
