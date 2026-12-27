//! `estela [file]` opens a drawing, or the start screen.
//! `estela export <file> --as <kind>` writes it out with no window.

use std::path::PathBuf;
use std::process::ExitCode;

use estela::files::{self, How, Kind};
use estela_core::eval::Evaluator;

const USAGE: &str = "\
Estela, Byard's studio for icons and drawings.

usage: estela [file]
       estela export <file> --as <svg|png|apng|byld|theme|family> [options]

options of export:
  --to <path>       where to write: a folder, or a file with --board
  --board <name>    only this board, and not all of them
  --scale <number>  how much larger than drawn (1)
  --weight <number> the weight of an icon, from 200 to 700 (400)
  --light           with the colours of a light ground
  --lit             with the light of an icon's drop
  --drop            only the drop of each icon that has one
  --bare            without what is behind the board
  --names           byld with the colours by their names in the theme";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let told = match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("estela {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("export") => export(&args[1..]).map(|line| println!("{line}")),
        Some(flag) if flag.starts_with('-') => Err(format!("unknown option `{flag}`\n{USAGE}")),
        path => window(path.map(PathBuf::from)),
    };
    match told {
        Ok(()) => ExitCode::SUCCESS,
        Err(says) => {
            eprintln!("estela: {says}");
            ExitCode::FAILURE
        }
    }
}

fn window(path: Option<PathBuf>) -> Result<(), String> {
    // Relative to where it was started, as who typed it means it.
    let path = path
        .map(|p| std::path::absolute(&p).map_err(|e| e.to_string()))
        .transpose()?;
    estela::app(path)?.run().map_err(|e| e.to_string())
}

/// What `estela export` was asked for.
struct Ask {
    file: PathBuf,
    how: How,
    to: Option<PathBuf>,
    board: Option<String>,
}

fn parse(args: &[String]) -> Result<Ask, String> {
    let mut args = args.iter();
    let (mut file, mut kind, mut to, mut board) = (None, None, None, None);
    let mut how = How::default();
    while let Some(arg) = args.next() {
        let mut next = || args.next().ok_or_else(|| format!("`{arg}` needs a value"));
        let number = |text: &String| {
            text.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or_else(|| format!("`{text}` is not a number above zero"))
        };
        match arg.as_str() {
            "--as" => {
                let word = next()?;
                kind = Some(Kind::named(word).ok_or_else(|| format!("there is no `{word}`"))?);
            }
            "--to" => to = Some(PathBuf::from(next()?)),
            "--board" => {
                let mut name = String::new();
                name.push_str(next()?);
                board = Some(name);
            }
            "--scale" => how.scale = number(next()?)?,
            "--weight" => how.weight = number(next()?)?,
            "--light" => how.dark = false,
            "--lit" => how.lit = true,
            "--drop" => how.drop = true,
            "--bare" => how.ground = false,
            "--names" => how.names = true,
            flag if flag.starts_with('-') => return Err(format!("unknown option `{flag}`")),
            path if file.is_none() => file = Some(PathBuf::from(path)),
            other => return Err(format!("one file at a time, and `{other}` is another")),
        }
    }
    how.kind = kind.ok_or("say what to write it as, like `--as svg`")?;
    Ok(Ask {
        file: file.ok_or("say which file")?,
        how,
        to,
        board,
    })
}

fn export(args: &[String]) -> Result<String, String> {
    let ask = parse(args)?;
    let mut evaluator = Evaluator::new(estela::letters());
    let opened = files::open(&ask.file, &mut evaluator)?;
    for note in &opened.notes {
        eprintln!("estela: {note}");
    }
    let document = opened.document;
    let ending = ask.how.kind.ending();
    let whole = matches!(ask.how.kind, Kind::Theme | Kind::Family);
    let board = match &ask.board {
        Some(name) => {
            let found = document.boards.iter().find(|b| b.name == *name);
            Some(found.ok_or_else(|| format!("there is no board called {name}"))?)
        }
        None if whole || document.boards.len() == 1 => document.boards.first(),
        None => None,
    };
    let Some(board) = board else {
        let folder = ask.to.unwrap_or_else(|| PathBuf::from("."));
        let n = files::every(&document, ask.how, &folder, &mut evaluator)?;
        return Ok(format!("{n} files in {}", folder.display()));
    };
    let bytes = files::board(&document, board, ask.how, &mut evaluator)?;
    let name = if whole { &document.name } else { &board.name };
    let name = format!("{}.{ending}", files::file_name(name));
    let to = match ask.to {
        Some(to) if to.is_dir() => to.join(name),
        Some(to) => to,
        None => PathBuf::from(name),
    };
    files::put(&to, &bytes)?;
    Ok(to.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::{Kind, parse};

    fn args(list: &[&str]) -> Result<super::Ask, String> {
        let list: Vec<String> = list.iter().map(|s| (*s).to_string()).collect();
        parse(&list)
    }

    #[test]
    fn what_to_write_is_read() {
        let ask = args(&["a.estela", "--as", "png", "--scale", "2", "--bare"]).unwrap();
        assert_eq!(ask.how.kind, Kind::Png);
        assert!((ask.how.scale - 2.0).abs() < 1e-9);
        assert!(!ask.how.ground);
    }

    #[test]
    fn what_is_wrong_is_said() {
        for (list, says) in [
            (
                &["a.estela"][..],
                "say what to write it as, like `--as svg`",
            ),
            (&["--as", "svg"], "say which file"),
            (&["a", "--as", "gif"], "there is no `gif`"),
            (&["a", "--as"], "`--as` needs a value"),
            (
                &["a", "--as", "svg", "--scale", "-1"],
                "`-1` is not a number above zero",
            ),
        ] {
            assert_eq!(args(list).err().unwrap(), says);
        }
    }
}
