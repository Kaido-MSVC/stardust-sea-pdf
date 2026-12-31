//! 頁面操作的命令：合併、分割、選取、刪除、重排與旋轉。

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use stardust_sea_pdf::edit::{
    self, PageItem, Rotation, Source, Sources, parse_pages, rotate_pages, split_every,
    without_pages,
};
use stardust_sea_pdf::{Password, output};

use crate::{Line, PASSWORD, read_line, read_password};

/// 是頁面操作的命令。
pub(crate) fn handles(command: &OsStr) -> bool {
    let commands = ["--merge", "--split", "--pages", "--rotate"];
    commands.iter().any(|known| command == *known)
}

/// 解讀完成的命令。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Command {
    inputs: Vec<PathBuf>,
    /// 輸出檔，分割時為資料夾。
    output: PathBuf,
    action: Action,
    password: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Merge,
    /// 每份的頁數。
    Every(usize),
    /// 以 `/` 分隔的頁碼。
    Ranges(String),
    Pages(String),
    Delete(String),
    /// 沒有頁碼時旋轉所有頁面。
    Rotate(Rotation, Option<String>),
}

impl Command {
    /// 參數無法辨識時為 `None`。
    pub(crate) fn parse(command: &OsStr, rest: &[OsString]) -> Option<Self> {
        let command = command.to_str()?;
        let is_option = |text: &OsStr| text.to_string_lossy().starts_with("--");
        let split = rest.iter().position(|text| is_option(text));
        let (values, options) = rest.split_at(split.unwrap_or(rest.len()));
        let mut password = false;
        // 其他選項只有一個，並依命令決定是否有值。
        let mut option: Option<(&str, Option<&str>)> = None;
        let mut options = options.iter();
        while let Some(name) = options.next() {
            if name == PASSWORD && !password {
                password = true;
                continue;
            }
            if option.is_some() {
                return None;
            }
            option = Some(match (command, name.to_str()?) {
                ("--split", name @ ("--every" | "--ranges")) | ("--rotate", name @ "--pages") => {
                    (name, Some(options.next()?.to_str()?))
                }
                ("--pages", "--delete") => ("--delete", None),
                _ => return None,
            });
        }
        let (inputs, output, action) = match (command, values) {
            ("--merge", [inputs @ .., output]) if inputs.len() >= 2 => {
                (inputs, output, Action::Merge)
            }
            ("--split", [input, output]) => {
                let action = match option {
                    Some(("--ranges", Some(ranges))) => Action::Ranges(ranges.to_owned()),
                    Some((_, Some(count))) => {
                        Action::Every(count.parse().ok().filter(|&count| count > 0)?)
                    }
                    _ => Action::Every(1),
                };
                (std::slice::from_ref(input), output, action)
            }
            ("--pages", [input, output, pages]) => {
                let pages = pages.to_str()?.to_owned();
                let action = if option.is_some() {
                    Action::Delete(pages)
                } else {
                    Action::Pages(pages)
                };
                (std::slice::from_ref(input), output, action)
            }
            ("--rotate", [input, output, degrees]) => {
                let degrees = degrees.to_str()?.parse().ok()?;
                let rotation = Rotation::from_degrees(degrees);
                let rotation = rotation.filter(|&rotation| rotation != Rotation::R0)?;
                let pages = option.and_then(|(_, pages)| pages).map(str::to_owned);
                (
                    std::slice::from_ref(input),
                    output,
                    Action::Rotate(rotation, pages),
                )
            }
            _ => return None,
        };
        Some(Self {
            inputs: inputs.iter().map(PathBuf::from).collect(),
            output: output.into(),
            action,
            password,
        })
    }

    /// 執行並列出警告。
    pub(crate) fn run(self) -> Result<(), String> {
        let passwords = self.passwords(io::stdin().lock())?;
        let sources = self.inputs.iter().zip(passwords);
        let sources =
            sources.map(|(path, password)| Source::from_path(path).with_password(password));
        let cancel = AtomicBool::new(false);
        let sources = Sources::open(sources.collect(), &cancel);
        let mut sources = sources.map_err(|error| error.to_string())?;
        let count = sources.page_count(0).unwrap_or(0);
        let mut items = sources.all_pages();
        let parse = |pages: &str| parse_pages(pages, count).map_err(|error| error.to_string());
        let listed = |pages: Vec<usize>| -> Vec<_> {
            pages
                .into_iter()
                .map(|page| PageItem::new(0, page))
                .collect()
        };
        let items = match self.action {
            Action::Merge => items,
            Action::Pages(pages) => listed(parse(&pages)?),
            Action::Delete(pages) => without_pages(items, 0, &parse(&pages)?),
            Action::Rotate(rotation, pages) => {
                let pages =
                    pages.map_or_else(|| Ok((1..=count).collect()), |pages| parse(&pages))?;
                rotate_pages(&mut items, 0, &pages, rotation);
                items
            }
            Action::Every(size) => {
                let parts = split_every(items, size);
                return split(&self.inputs[0], &self.output, &mut sources, parts);
            }
            Action::Ranges(ranges) => {
                let parts = ranges.split('/').map(|pages| parse(pages).map(listed));
                let parts = parts.collect::<Result<_, _>>()?;
                return split(&self.inputs[0], &self.output, &mut sources, parts);
            }
        };
        let warnings = output::commit_pages(&self.output, &mut sources, &items, |_| {});
        print(&sources, &warnings.map_err(|error| error.to_string())?);
        Ok(())
    }

    /// 合併時每個來源一行，空行表示沒有密碼。其他命令只有一行，不可空白。
    fn passwords(&self, mut input: impl io::BufRead) -> Result<Vec<Option<Password>>, String> {
        let count = self.inputs.len();
        if !self.password {
            return Ok((0..count).map(|_| None).collect());
        }
        if self.action != Action::Merge {
            return Ok(vec![Some(read_password(input)?)]);
        }
        let mut passwords = Vec::new();
        for index in 0..count {
            let line = read_line(&mut input);
            let line = line.map_err(|error| format!("第 {} 個檔案：{error}", index + 1))?;
            passwords.push(match line {
                Line::Password(password) => Some(password),
                Line::Blank => None,
                Line::End => {
                    return Err(format!(
                        "標準輸入只有 {index} 行，須每個 PDF 一行，共 {count} 行，沒有密碼的留空行"
                    ));
                }
            });
        }
        Ok(passwords)
    }
}

/// 每一份寫成 `<原檔名>-001.pdf`。
fn split(
    input: &Path,
    folder: &Path,
    sources: &mut Sources<'_>,
    parts: Vec<Vec<PageItem>>,
) -> Result<(), String> {
    if !folder.is_dir() {
        return Err("輸出資料夾不存在".into());
    }
    let stem = input.file_stem().unwrap_or_default();
    let targets = parts.into_iter().enumerate().map(|(index, pages)| {
        let mut name = stem.to_owned();
        name.push(format!("-{:03}.pdf", index + 1));
        (folder.join(name), pages)
    });
    let targets: Vec<_> = targets.collect();
    let written = output::commit_parts(sources, &targets, |_| {});
    let written = written.map_err(|error| error.to_string())?;
    // 多數的警告每一份都相同，只列一次。
    let mut previous: &[edit::Warning] = &[];
    for ((target, _), warnings) in targets.iter().zip(&written) {
        if !warnings.is_empty() && warnings != previous {
            println!("{}：", target.display());
            print(sources, warnings);
        }
        previous = warnings;
    }
    println!("已輸出 {} 個檔案", written.len());
    Ok(())
}

fn print(sources: &Sources<'_>, warnings: &[edit::Warning]) {
    for warning in warnings {
        if sources.count() == 1 {
            println!("警告：{warning}");
        } else {
            let number = warning.source + 1;
            let name = sources.name(warning.source).unwrap_or("".as_ref());
            println!("第 {number} 個檔案「{}」警告：{warning}", name.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Option<Command> {
        let mut words = line.split(' ').map(OsString::from);
        let command = words.next().expect("有命令");
        Command::parse(&command, &words.collect::<Vec<_>>())
    }

    #[test]
    fn commands_accept_only_their_own_options() {
        assert!(!handles(OsStr::new("--convert")));
        for (line, inputs, action) in [
            ("--merge a b out", 2, Action::Merge),
            ("--merge a b c out --password-stdin", 3, Action::Merge),
            ("--split a dir", 1, Action::Every(1)),
            ("--split a dir --every 3", 1, Action::Every(3)),
            (
                "--split a dir --password-stdin --ranges 1-2/3-",
                1,
                Action::Ranges("1-2/3-".into()),
            ),
            ("--pages a out 3-1", 1, Action::Pages("3-1".into())),
            ("--pages a out 2 --delete", 1, Action::Delete("2".into())),
            ("--rotate a out 90", 1, Action::Rotate(Rotation::R90, None)),
            (
                "--rotate a out 270 --pages 1",
                1,
                Action::Rotate(Rotation::R270, Some("1".into())),
            ),
        ] {
            let command = parse(line).expect(line);
            assert_eq!(command.inputs.len(), inputs, "{line}");
            assert_eq!(command.action, action, "{line}");
            assert_eq!(command.password, line.contains(PASSWORD), "{line}");
        }
        for line in [
            "--merge a out",
            "--merge a b out --delete",
            "--merge a b out --password-stdin --password-stdin",
            "--split a",
            "--split a dir --every",
            "--split a dir --every 0",
            "--split a dir --every 2 --ranges 1",
            "--pages a out",
            "--pages a out 1 --delete 2",
            "--pages a out 1 --password secret",
            "--rotate a out 0",
            "--rotate a out 45",
            "--rotate a out 90 1",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    #[test]
    fn merging_reads_one_password_line_per_file() {
        let merge = parse("--merge a b c out --password-stdin");
        let merge = merge.expect("有效");
        let read = |text: &str| {
            let passwords = merge.passwords(text.as_bytes())?;
            Ok::<_, String>(passwords.iter().map(Option::is_some).collect::<Vec<_>>())
        };
        assert_eq!(read("one\n\nthree"), Ok(vec![true, false, true]));
        assert_eq!(read("one\r\n\r\n\r\n"), Ok(vec![true, false, false]));
        let error = read("one\ntwo\n").expect_err("行數不足");
        assert!(error.contains("只有 2 行"), "{error}");
        assert!(!error.contains("one"), "{error}");
        let single = parse("--pages a out 1 --password-stdin");
        let single = single.expect("有效");
        assert!(single.passwords(&b"\n"[..]).is_err());
        assert_eq!(
            single.passwords(&b"x\n"[..]).map(|found| found.len()),
            Ok(1)
        );
    }
}
