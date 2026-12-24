// What the guide adds to mdBook's own scripts: the outline of the page beside
// it, a mark for each exercise solved and how many of a course are done, a word
// on the copy button, T for the scheme, and the light under a hand. Progress is kept in this browser
// only, under "byard-learn".
(function () {
  "use strict";

  var KEY = "byard-learn";
  function load() {
    try { return JSON.parse(localStorage.getItem(KEY)) || {}; } catch (e) { return {}; }
  }
  function save(state) {
    try { localStorage.setItem(KEY, JSON.stringify(state)); } catch (e) { /* private mode */ }
  }
  // The page's path inside the guide, the same in every version of it.
  function page(href) {
    var path = new URL(href || location.href, location.href).pathname;
    return path.replace(/^.*\/guide\/[^/]+\//, "").replace(/^\//, "");
  }

  function outline() {
    var found = document.querySelector("#mdbook-sidebar .on-this-page");
    var aside = document.querySelector(".outline");
    if (!found || !aside) return;
    var title = document.createElement("h2");
    title.textContent = "On this page";
    aside.append(title, found.firstElementChild);
    found.remove();
  }

  function exercises() {
    var boxes = document.querySelectorAll("main .exercise");
    if (!boxes.length) return;
    var state = load();
    var here = page();
    var done = state[here] = state[here] || { total: 0, done: [] };
    done.total = boxes.length;
    save(state);

    var bar = document.createElement("div");
    bar.className = "course-progress";
    bar.innerHTML = '<span class="track"><span class="fill"></span></span><span class="count"></span>';
    function count() {
      var n = done.done.length;
      bar.querySelector(".fill").style.width = (100 * n / done.total) + "%";
      bar.querySelector(".count").textContent = n + " of " + done.total + " exercises done";
    }

    boxes.forEach(function (box) {
      var heading = box.querySelector("h3");
      if (!heading || !heading.id) return;
      var id = heading.id;
      var button = document.createElement("button");
      button.type = "button";
      button.className = "done";
      function show() {
        var on = done.done.indexOf(id) >= 0;
        button.setAttribute("aria-pressed", on ? "true" : "false");
        button.textContent = on ? "Done" : "Mark done";
        box.classList.toggle("is-done", on);
      }
      button.addEventListener("click", function () {
        var at = done.done.indexOf(id);
        if (at >= 0) done.done.splice(at, 1); else done.done.push(id);
        save(state);
        show();
        count();
      });
      show();
      box.appendChild(button);
    });

    var lead = document.querySelector("main h1");
    if (lead) (lead.nextElementSibling || lead).after(bar);
    count();
  }

  // On a page of cards, a course already opened says how far it has got.
  function cards() {
    var state = load();
    document.querySelectorAll("main .cards li > a:first-child").forEach(function (link) {
      var course = state[page(link.href)];
      if (!course || !course.total) return;
      var note = document.createElement("span");
      note.className = "progress";
      note.textContent = course.done.length + " of " + course.total + " exercises done";
      link.parentElement.appendChild(note);
    });
  }

  // mdBook gives the template only the links to the chapters around this one,
  // so their names come from the chapter list.
  function pagerNames() {
    var links = document.querySelectorAll("#mdbook-sidebar a[href]");
    document.querySelectorAll(".pager a").forEach(function (link) {
      var name = link.querySelector(".name");
      if (!name || name.textContent) return;
      for (var i = 0; i < links.length; i++) {
        if (links[i].href !== link.href) continue;
        var copy = links[i].cloneNode(true);
        copy.querySelectorAll("strong").forEach(function (n) { n.remove(); });
        name.textContent = copy.textContent.trim();
        return;
      }
    });
  }

  function copyWord() {
    document.addEventListener("click", function (event) {
      var button = event.target.closest && event.target.closest(".clip-button");
      if (!button) return;
      button.classList.add("copied");
      setTimeout(function () { button.classList.remove("copied"); }, 1600);
    });
  }

  function schemeKey() {
    document.addEventListener("keydown", function (event) {
      if (event.key !== "t" && event.key !== "T") return;
      if (event.altKey || event.ctrlKey || event.metaKey) return;
      var tag = (event.target.tagName || "").toLowerCase();
      if (tag === "input" || tag === "textarea" || event.target.isContentEditable) return;
      var dark = document.documentElement.classList.contains("coal");
      var choice = document.getElementById(dark ? "mdbook-theme-light" : "mdbook-theme-coal");
      if (choice) choice.click();
    });
  }

  // The light under a hand: the five lights on the edge near the pointer, and
  // round it from where it is pressed. byard.css draws both.
  function light() {
    var calm = matchMedia("(prefers-reduced-motion: reduce)");
    document.querySelectorAll(".pager .button, .cards li, .search-button, .exercise .done").forEach(function (e) {
      e.classList.add("edge", "press");
    });
    var warm = [];
    var at = null;
    function feel() {
      var now = [];
      document.querySelectorAll(".edge").forEach(function (e) {
        var b = e.getBoundingClientRect();
        var far = Math.hypot(Math.max(b.left - at.x, 0, at.x - b.right), Math.max(b.top - at.y, 0, at.y - b.bottom));
        if (far > 44) return;
        e.style.setProperty("--mx", at.x - b.left + "px");
        e.style.setProperty("--my", at.y - b.top + "px");
        e.style.setProperty("--heat", 1 - (far / 44) * 0.85);
        now.push(e);
      });
      warm.forEach(function (e) { if (now.indexOf(e) < 0) e.style.setProperty("--heat", 0); });
      warm = now;
      at = null;
    }
    addEventListener("pointermove", function (event) {
      if (event.pointerType !== "mouse") return;
      if (!at) requestAnimationFrame(feel);
      at = { x: event.clientX, y: event.clientY };
    }, { passive: true });
    function strike(e, x, y) {
      var r = e.getBoundingClientRect();
      var i = document.createElement("i");
      i.className = "strike";
      i.style.setProperty("--mx", x - r.left + "px");
      i.style.setProperty("--my", y - r.top + "px");
      i.style.setProperty("--far", Math.hypot(Math.max(x - r.left, r.right - x), Math.max(y - r.top, r.bottom - y)) + "px");
      e.append(i);
      setTimeout(function () { i.remove(); }, 900);
    }
    addEventListener("pointerdown", function (event) {
      var e = !event.button && !calm.matches && event.target.closest && event.target.closest(".press");
      if (e) strike(e, event.clientX, event.clientY);
    }, { passive: true });
  }

  function run() {
    outline();
    pagerNames();
    exercises();
    cards();
    copyWord();
    schemeKey();
    light();
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", run);
  else run();
})();
