# The web

`byard build --web` writes a project as a page that any static host can serve. The same views
run in it, drawn by the same engine on a canvas.

```sh
byard build --web
python3 -m http.server -d .byard/web
```

Open `http://localhost:8000`. The directory has the page, the program and Byard itself as
WebAssembly. Copy it to GitHub Pages, a bucket or your own server as it is. It needs no special
headers and works from any path.

The first build downloads Byard's module for the web, which is the same for every project. You do
not need Rust.

## What a visitor needs

A browser with WebGPU or WebGL2, which is every current one. The page loads the module that fits.
The first visit downloads about 1.9 MB with WebGPU and 2.6 MB with WebGL2 if your host compresses
files, and `byard build --web` prints the numbers for your program. Check that your host compresses
`.wasm` files, or the download is almost three times that.

## What is different in a page

- **Fonts.** A page cannot read the fonts of the system. Declare the ones you use under
  `[assets.fonts]`; a project that declares none gets Manrope. The build lists the characters none
  of your fonts has.
- **`Http`** follows the browser's rules. A server on another origin has to allow the page (CORS),
  and a path on its own, `/api/items`, is asked of the page's server.
- **`Store`** is kept in the browser, for that origin. Set `[bundle] id` so that two apps on one
  origin do not share it.
- **`System`** opens links. `reveal`, the file dialogs, `notify`, `badge` and `progress` answer
  `err` with the kind `unsupported`, and the build warns about each.
- **Keys.** A key your program does not use is the browser's, and Tab goes on to the rest of the
  page after the last element.

Some programs are not built, and the build says where each reason is: one that writes its own
`Window`s or `Panel`s, one with views drawn in Rust, and one that injects a controller of its own
or a desktop service. Ask a server with `Http` for what a controller did.

## In a page of your own

Leave out `index.html` and name the program on a canvas:

```html
<canvas data-byard="app.byweb" style="width: 100%; height: 400px"></canvas>
<script type="module" src="byard.js"></script>
```

The program takes the size of the canvas and follows it. From a script, start and stop it
yourself:

```js
import { run } from "./byard.js";

const app = await run(document.querySelector("canvas"), "app.byweb");
app.stop();
```

A canvas is one picture to a screen reader, so the page also has an unseen element for each part of
your program, with its role, name and state. They come from the same `a11y_` attributes as on the
desktop. See [accessibility](accessibility.md).
