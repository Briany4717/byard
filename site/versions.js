// Lists the versions of the guide, on the home page and in the guide itself.
// The same file serves both: the guide copies it next to its own pages, so where
// the site starts is read from where this script was loaded from.
(function () {
  "use strict";

  var script = document.currentScript;
  if (!script || !script.src) return;

  // The guide's builder names the copy it makes of this file with a hash.
  var inGuide = /\/guide\/[^/]+\/versions(-[0-9a-f]+)?\.js$/.test(script.src);
  var base = script.src.replace(
    inGuide ? /guide\/[^/]+\/versions(-[0-9a-f]+)?\.js$/ : /versions\.js$/,
    ""
  );

  function label(entry) {
    if (entry.name === "dev") return "Development";
    return entry.name + (entry.prerelease ? " (pre-release)" : "");
  }

  function home(data) {
    var list = document.getElementById("version-list");
    if (!list) return;
    list.textContent = "";
    data.versions.forEach(function (entry) {
      var item = document.createElement("li");
      var link = document.createElement("a");
      link.href = base + entry.path;
      link.textContent = label(entry);
      item.appendChild(link);
      var tag = document.createElement("span");
      tag.className = "tag";
      if (entry.name === data.latest) tag.textContent = "Latest release";
      else if (entry.name === "dev") tag.textContent = "Main branch";
      if (tag.textContent) item.appendChild(tag);
      list.appendChild(item);
    });
  }

  function picker(data) {
    // The guide's own bar has a place for it; guides from before it had mdBook's.
    var bar = document.querySelector(".version-slot") || document.querySelector(".menu-bar .right-buttons");
    var current = location.pathname.match(/\/guide\/([^/]+)\//);
    if (!bar || !current) return;

    var select = document.createElement("select");
    select.className = "version-picker";
    select.setAttribute("aria-label", "Version of the guide");
    data.versions.forEach(function (entry) {
      var option = document.createElement("option");
      option.value = entry.name;
      option.textContent = label(entry);
      option.selected = entry.name === current[1] || (current[1] === "latest" && entry.name === data.latest);
      select.appendChild(option);
    });

    // The same page in the other version when it has one, its first page when not.
    select.addEventListener("change", function () {
      var entry = data.versions.filter(function (e) { return e.name === select.value; })[0];
      if (!entry) return;
      var rest = location.pathname.replace(/^.*\/guide\/[^/]+\//, "");
      var same = base + entry.path + rest;
      fetch(same, { method: "HEAD" })
        .then(function (r) { location.href = r.ok ? same : base + entry.path; })
        .catch(function () { location.href = base + entry.path; });
    });
    bar.insertBefore(select, bar.firstChild);
  }

  fetch(base + "versions.json")
    .then(function (r) { return r.ok ? r.json() : null; })
    .then(function (data) {
      if (!data) return;
      if (inGuide) picker(data); else home(data);
    })
    .catch(function () { /* The links already on the page keep working. */ });
})();
