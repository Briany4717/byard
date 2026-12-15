// Colours byld code, in the guide and on the home page. It follows the
// grammar the VS Code extension ships (editors/vscode/syntaxes) and the words
// of the language reference, so the three read the same.
//
// It finds every <code class="language-byld"> (mdBook's name for a byld fence)
// and every <code class="byld">, and wraps each word in a <span> with one of
// these classes, which byard.css and site/style.css colour:
//
//   b-c  comments                b-s  text, between quotes
//   b-k  keywords, and words     b-e  an escape or a {placeholder} in text
//        that act as one         b-n  numbers, durations, angles, colours
//   b-t  type names              b-p  a property name before its colon
//   b-v  views and elements      b-l  true, false and none
//
// A colour literal also gets a small square of its colour before it.
// Elements already in the code, such as the <mark> the home page puts around
// new lines, are kept: only their text is coloured.
(function () {
  "use strict";

  var KEYWORDS = /^(View|var|let|fn|inject|as|for|in|when|else|style|untrack|with|merge|use)$/;
  // Words that mean something only in one place. They are coloured as
  // keywords when a name, a number, text or a block follows them, so
  // `on hover {` is coloured and `let on = 1` is not.
  var CONTEXTUAL = /^(type|enum|context|private|provide|bind|key|on|mount|unmount|change|measure|every|after|route|tab|if|match|each|done|ok|err|return)$/;
  var LITERALS = /^(true|false|none)$/;
  var TYPES = /^(Int|Float|Bool|Str|List|Map|Set|Fn|Color|Duration|Angle|Style)$/;

  var TOKEN = new RegExp(
    [
      "(\\/\\/[^\\n]*)", // 1 line comment
      "(\\/\\*[\\s\\S]*?(?:\\*\\/|$))", // 2 block comment
      '(")', // 3 text
      "(#[0-9a-fA-F]{8}\\b|#[0-9a-fA-F]{6}\\b|#[0-9a-fA-F]{3}\\b)", // 4 #colour
      "(0x[0-9a-fA-F]+\\b|0b[01]+\\b)", // 5 hex and binary
      "(-?[0-9][0-9_]*(?:\\.[0-9][0-9_]*)?(?:[eE][+-]?[0-9]+)?(?:deg|rad|ms|min|s|%)?)", // 6 number
      "([A-Za-z_][A-Za-z0-9_]*)", // 7 word
      "(=>)", // 8 arrow
    ].join("|"),
    "g"
  );

  function span(cls, text) {
    var s = document.createElement("span");
    s.className = cls;
    s.textContent = text;
    return s;
  }

  // The colour a literal stands for, as CSS, or null when it is not one.
  // `0x` with eight digits is 0xAARRGGBB; `#` with eight is #RRGGBBAA.
  function colour(text) {
    var d;
    if (text[0] === "#") {
      d = text.slice(1);
      if (d.length === 3) d = d[0] + d[0] + d[1] + d[1] + d[2] + d[2];
      return "#" + d;
    }
    if (text.slice(0, 2) !== "0x") return null;
    d = text.slice(2);
    if (d.length === 6) return "#" + d;
    if (d.length === 8) return "#" + d.slice(2) + d.slice(0, 2);
    return null;
  }

  // Where a text literal that opens at `from` ends, with its placeholders:
  // returns [end, parts], each part [kind, text] with kind "s" or "e" or a
  // nested piece of code to colour.
  function readText(src, from) {
    var parts = [];
    var i = from + 1;
    var start = from;
    while (i < src.length && src[i] !== '"' && src[i] !== "\n") {
      if (src[i] === "\\") {
        if (i > start) parts.push(["s", src.slice(start, i)]);
        parts.push(["e", src.slice(i, i + 2)]);
        i += 2;
        start = i;
      } else if (src[i] === "{") {
        if (i > start) parts.push(["s", src.slice(start, i)]);
        var depth = 1;
        var j = i + 1;
        while (j < src.length && depth > 0 && src[j] !== "\n") {
          if (src[j] === "{") depth++;
          else if (src[j] === "}") depth--;
          j++;
        }
        parts.push(["e", "{"]);
        parts.push(["code", src.slice(i + 1, depth === 0 ? j - 1 : j)]);
        if (depth === 0) parts.push(["e", "}"]);
        i = j;
        start = i;
      } else {
        i++;
      }
    }
    if (src[i] === '"') i++;
    if (i > start) parts.push(["s", src.slice(start, i)]);
    return [i, parts];
  }

  // The coloured pieces of `src`, as a DocumentFragment.
  function colourText(src) {
    var out = document.createDocumentFragment();
    var last = 0;
    var m;
    TOKEN.lastIndex = 0;
    while ((m = TOKEN.exec(src))) {
      if (m.index > last) out.appendChild(document.createTextNode(src.slice(last, m.index)));
      var text = m[0];
      var end = TOKEN.lastIndex;
      if (m[1] || m[2]) {
        out.appendChild(span("b-c", text));
      } else if (m[3]) {
        var read = readText(src, m.index);
        end = read[0];
        read[1].forEach(function (p) {
          if (p[0] === "code") out.appendChild(colourText(p[1]));
          else out.appendChild(span(p[0] === "s" ? "b-s" : "b-e", p[1]));
        });
      } else if (m[4] || m[5] || m[6]) {
        var c = colour(text);
        var n = span("b-n", text);
        if (c) {
          var chip = span("b-chip", "");
          chip.style.setProperty("--chip", c);
          chip.setAttribute("aria-hidden", "true");
          n.insertBefore(chip, n.firstChild);
        }
        out.appendChild(n);
      } else if (m[7]) {
        var rest = src.slice(end, end + 64).trimStart();
        var after = rest[0] || "";
        var before = src[m.index - 1];
        if (KEYWORDS.test(text)) out.appendChild(span("b-k", text));
        else if (LITERALS.test(text)) out.appendChild(span("b-l", text));
        else if (TYPES.test(text)) out.appendChild(span("b-t", text));
        else if (/^[A-Z]/.test(text)) out.appendChild(span("b-v", text));
        else if (rest[0] === ":" && rest[1] !== ":" && before !== ".")
          out.appendChild(span("b-p", text));
        else if (CONTEXTUAL.test(text) && /[A-Za-z0-9_"{(#]/.test(after))
          out.appendChild(span("b-k", text));
        else out.appendChild(document.createTextNode(text));
      } else {
        out.appendChild(span("b-k", text));
      }
      last = end;
      TOKEN.lastIndex = end;
    }
    if (last < src.length) out.appendChild(document.createTextNode(src.slice(last)));
    return out;
  }

  function colourNode(node) {
    Array.prototype.slice.call(node.childNodes).forEach(function (child) {
      if (child.nodeType === 3) node.replaceChild(colourText(child.nodeValue), child);
      else if (child.nodeType === 1) colourNode(child);
    });
  }

  function highlight(code) {
    if (code.dataset.byld) return;
    code.dataset.byld = "done";
    // mdBook's highlighter has already been through the block and guessed a
    // language; start again from the text.
    if (code.classList.contains("hljs")) code.textContent = code.textContent;
    code.classList.add("byld-code");
    colourNode(code);
  }

  function run() {
    var all = document.querySelectorAll("code.language-byld, code.byld");
    Array.prototype.forEach.call(all, highlight);
  }

  window.byld = { highlight: highlight, run: run };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", run);
  else run();
})();
