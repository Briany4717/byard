//! What the canvas shows, as the views read it: the previews of the file in
//! focus, each in its variants, and what went wrong.

/// The canvas, as the preview thread last left it.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct CanvasState {
    /// Counts up each time anything here changes.
    pub version: i64,
    /// The project's folder.
    pub root: String,
    /// The file in focus.
    pub file: String,
    /// Why the previews are not drawn anew: the file does not parse, or the
    /// program has an error outside them. The empty text when they are.
    pub problem: String,
    /// The line of [`problem`](Self::problem) in the file, or 0.
    #[host(rename = "problemLine")]
    pub problem_line: i64,
    /// The cells, pinned ones first, then the file's, in written order.
    pub cells: Vec<CellState>,
    /// The pinned previews, by address.
    pub pinned: Vec<String>,
    /// The preview shown as a matrix, or the empty text.
    pub matrix: String,
}

/// One preview in one variant.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct CellState {
    /// Its id: the address and the variant, `Tile/stock value@240x120-l`.
    pub id: String,
    /// The preview's address, `Tile/stock value`.
    pub address: String,
    /// The view it draws.
    pub view: String,
    /// The preview's name.
    pub name: String,
    /// The file the preview is written in.
    pub file: String,
    /// `pinned`, or `file` for a preview of the file in focus.
    pub group: String,
    /// The variant, as the canvas labels it: `240 × 120, dark`.
    pub label: String,
    /// Its size, logical pixels.
    pub width: i64,
    /// Its size, logical pixels.
    pub height: i64,
    /// Whether it is drawn in the dark scheme.
    pub dark: bool,
    /// Whether its values were made up, for a view with no preview.
    #[host(rename = "madeUp")]
    pub made_up: bool,
    /// The `preview` block a made-up preview would write.
    #[host(rename = "madeUpSource")]
    pub made_up_source: String,
    /// What went wrong drawing it, or the empty text.
    pub fault: String,
    /// Why it stopped (a panic), or the empty text. It starts again when
    /// asked.
    pub stopped: String,
    /// The controller calls it made that no `answer` gave a result for.
    #[host(rename = "notRun")]
    pub not_run: Vec<String>,
    /// How many frames it has drawn.
    pub frames: i64,
    /// What its last frame does not fit: cut text, elements past their
    /// parent.
    pub overflows: Vec<super::overflow::Overflow>,
}
