//! 將版面寫成 `CommonMark`，表格使用 GFM 語法或 HTML。規則見 ADR-029。

mod inline;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::sync::atomic::AtomicBool;

use self::inline::{Inline, Place, Weight};
use super::{Capped, MAX_OUTPUT, check_cancel, invalid};
use crate::convert::Prepared;
use crate::layout::flow;
use crate::model::{Block, Cell, Figure, Marker, PageLayout, Paragraph, RunKind, Table, VMerge};
use crate::output::{Picture, PictureFormat};

/// 寫出 Markdown。圖片以 `folder` 內的相對路徑引用。
///
/// # Errors
///
/// 沒有頁面、版面引用不存在的圖片、超過大小上限、已取消或寫入失敗。
pub(crate) fn write<W: Write>(
    document: &Prepared,
    out: W,
    folder: &str,
    cancel: &AtomicBool,
) -> io::Result<W> {
    check_cancel(cancel)?;
    if document.pages.is_empty() {
        return Err(invalid("沒有可寫出的頁面"));
    }
    let pictures = Pictures::new(document, folder);
    let stored = pictures.stored().map(|(_, picture)| picture.data.len());
    let mut body = Body {
        out: Capped {
            inner: out,
            left: MAX_OUTPUT.saturating_sub(stored.sum()),
        },
        pictures,
        cancel,
        last: Last::Nothing,
    };
    for page in &document.pages {
        body.page(page)?;
    }
    if body.last != Last::Nothing {
        body.out.write_all(b"\n")?;
    }
    body.out.flush()?;
    Ok(body.out.inner)
}

/// 文件引用的圖片與檔名。
#[derive(Debug)]
pub(crate) struct Pictures<'a> {
    all: &'a [Picture],
    /// 圖片的索引，以及不含副檔名的檔名。
    names: BTreeMap<usize, String>,
    /// 已編碼的資料夾，不是空字串時以 `/` 結尾。
    folder: String,
}

impl<'a> Pictures<'a> {
    pub(crate) fn new(document: &'a Prepared, folder: &str) -> Self {
        let mut used = BTreeSet::new();
        for page in &document.pages {
            referenced(&page.blocks, &mut used);
            for figure in &page.floats {
                used.extend(figure.picture);
                referenced(&figure.blocks, &mut used);
            }
        }
        let names = used.into_iter().enumerate();
        let mut folder = inline::path(folder.trim_end_matches('/'));
        if !folder.is_empty() {
            folder.push('/');
        }
        Self {
            all: &document.pictures,
            names: names
                .map(|(order, index)| (index, format!("image-{:03}", order + 1)))
                .collect(),
            folder,
        }
    }

    /// 需要存檔的圖片。
    pub(crate) fn stored(&self) -> impl Iterator<Item = (String, &'a Picture)> + '_ {
        self.names.iter().filter_map(|(index, name)| {
            let picture = self.all.get(*index)?;
            Some((file_name(name, picture), picture))
        })
    }

    /// 圖片的名稱與相對路徑。
    fn find(&self, index: usize) -> io::Result<(&str, String)> {
        let found = self.names.get(&index).zip(self.all.get(index));
        let (name, picture) = found.ok_or_else(|| invalid("版面引用不存在的圖片"))?;
        let path = format!("{}{}", self.folder, file_name(name, picture));
        Ok((name, path))
    }

    /// 自成一段的圖片。
    fn standing(&self, index: usize) -> io::Result<String> {
        let (name, path) = self.find(index)?;
        Ok(format!("![{name}]({path})"))
    }
}

fn file_name(name: &str, picture: &Picture) -> String {
    let extension = match picture.format {
        PictureFormat::Png => "png",
        PictureFormat::Jpeg => "jpg",
    };
    format!("{name}.{extension}")
}

/// 收集區塊內的圖片。
fn referenced(blocks: &[Block], used: &mut BTreeSet<usize>) {
    let mut paragraph = |p: &Paragraph| {
        used.extend(p.runs.iter().filter_map(|run| match &run.kind {
            RunKind::Figure(figure) => figure.picture,
            _ => None,
        }));
    };
    for block in blocks {
        match block {
            Block::Paragraph(p) => paragraph(p),
            Block::Table(table) => {
                let cells = table.rows.iter().flat_map(|row| &row.cells);
                cells
                    .flat_map(|cell| &cell.paragraphs)
                    .for_each(&mut paragraph);
            }
            Block::Separator(_) => {}
        }
    }
}

/// 最後寫出的內容，決定下一段之前的間隔。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Last {
    Nothing,
    /// 清單編號與 Markdown 的清單符號。
    Item(usize, char),
    Block,
}

struct Body<'a, W> {
    out: Capped<W>,
    pictures: Pictures<'a>,
    cancel: &'a AtomicBool,
    last: Last,
}

impl<W: Write> Body<'_, W> {
    fn page(&mut self, page: &PageLayout) -> io::Result<()> {
        let mut floats = floats(page).into_iter().peekable();
        for index in 0..=page.blocks.len() {
            check_cancel(self.cancel)?;
            while let Some((_, figure)) = floats.next_if(|(gap, _)| *gap == index) {
                self.figure(figure)?;
            }
            if let Some(block) = page.blocks.get(index) {
                self.block(block)?;
            }
        }
        Ok(())
    }

    /// 寫出一個區塊，內容不可為空，也不含結尾的換行。
    fn put(&mut self, next: Last, text: &str) -> io::Result<()> {
        let gap = match (self.last, next) {
            (Last::Nothing, _) => "",
            (Last::Item(list, _), Last::Item(same, _)) if list == same => "\n",
            // 符號相同的相鄰清單會被接成一個。
            (Last::Item(_, sign), Last::Item(_, same)) if sign == same => "\n\n<!-- -->\n\n",
            _ => "\n\n",
        };
        self.out.write_all(gap.as_bytes())?;
        self.out.write_all(text.as_bytes())?;
        self.last = next;
        Ok(())
    }

    fn inline(&mut self, inline: &Inline) -> io::Result<()> {
        if inline.is_empty() {
            return Ok(());
        }
        let text = inline.markdown(Place::Paragraph, &self.pictures)?;
        self.put(Last::Block, &text)
    }

    fn block(&mut self, block: &Block) -> io::Result<()> {
        match block {
            Block::Paragraph(paragraph) => self.paragraph(paragraph),
            Block::Table(table) => {
                let text = if simple(table) {
                    self.pipes(table)?
                } else {
                    self.html(table)?
                };
                if text.is_empty() {
                    return Ok(());
                }
                self.put(Last::Block, &text)
            }
            Block::Separator(_) => self.put(Last::Block, "***"),
        }
    }

    /// 自成一段的圖片、圖上的文字與側欄。
    fn figure(&mut self, figure: &Figure) -> io::Result<()> {
        if let Some(picture) = figure.picture {
            let text = self.pictures.standing(picture)?;
            self.put(Last::Block, &text)?;
        }
        self.inline(&Inline::labels(&figure.labels)?)?;
        for block in &figure.blocks {
            self.block(block)?;
        }
        Ok(())
    }

    fn paragraph(&mut self, p: &Paragraph) -> io::Result<()> {
        if let ([run], None, None) = (p.runs.as_slice(), p.heading, p.list) {
            if let RunKind::Figure(figure) = &run.kind {
                return self.figure(figure);
            }
        }
        let weight = if p.heading.is_some() {
            Weight::Implied
        } else {
            Weight::Kept
        };
        let inline = Inline::new(&p.runs, weight)?;
        if let Some(level) = p.heading {
            if inline.is_empty() {
                return Ok(());
            }
            let text = inline.markdown(Place::Heading, &self.pictures)?;
            let marks = "#".repeat(usize::from(level.clamp(1, 6)));
            return self.put(Last::Block, &format!("{marks} {text}"));
        }
        let Some(item) = p.list else {
            return self.inline(&inline);
        };
        let (sign, marker) = match item.marker {
            Marker::Number {
                value,
                suffix: sign @ ('.' | ')'),
            } => (sign, format!("{value}{sign}")),
            Marker::Bullet(ch) if ch != '✓' => ('-', "-".to_owned()),
            // 沒有對應的語法，標記保留為文字。
            Marker::Number { value, suffix } => {
                let text = inline.markdown(Place::Heading, &self.pictures)?;
                return self.put(Last::Block, &format!("{value}{suffix}{text}"));
            }
            Marker::Bullet(ch) => {
                let text = inline.markdown(Place::Heading, &self.pictures)?;
                return self.put(Last::Block, format!("{ch} {text}").trim_end());
            }
        };
        let text = inline.markdown(Place::Item, &self.pictures)?;
        let text = format!("{marker} {text}");
        self.put(Last::Item(item.list, sign), text.trim_end())
    }

    /// GFM 表格。
    fn pipes(&self, table: &Table) -> io::Result<String> {
        let mut out = String::new();
        let columns = table.col_widths.len();
        if table.header_rows == 0 {
            // 不知道哪一列是標題，以空白表頭保留所有資料。
            out.push('|');
            out.push_str(&"  |".repeat(columns));
            rule(&mut out, columns);
        }
        for (index, row) in table.rows.iter().enumerate() {
            check_cancel(self.cancel)?;
            let weight = if index < table.header_rows {
                Weight::Implied
            } else {
                Weight::Kept
            };
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('|');
            for cell in &row.cells {
                let text = match contents(cell).next() {
                    Some(p) => {
                        Inline::new(&p.runs, weight)?.markdown(Place::Cell, &self.pictures)?
                    }
                    None => String::new(),
                };
                out.push(' ');
                out.push_str(&text);
                out.push_str(" |");
            }
            if index + 1 == table.header_rows {
                rule(&mut out, columns);
            }
        }
        Ok(out)
    }

    /// HTML 表格。空行會結束 HTML 區塊，因此每列一行，中間沒有空行。
    fn html(&self, table: &Table) -> io::Result<String> {
        if table.rows.is_empty() {
            return Ok(String::new());
        }
        let grid: Vec<BTreeMap<usize, &Cell>> = table.rows.iter().map(|row| starts(row)).collect();
        let headers = &table.rows[..table.header_rows.min(table.rows.len())];
        // 跨出標題列的合併會被 `thead` 截斷。
        let head = !headers.is_empty()
            && headers.len() < table.rows.len()
            && headers
                .iter()
                .flat_map(|row| &row.cells)
                .all(|cell| cell.vmerge == VMerge::None);
        let mut out = "<table>\n".to_owned();
        if head {
            out.push_str("<thead>\n");
        }
        for (index, row) in grid.iter().enumerate() {
            check_cancel(self.cancel)?;
            let (name, weight) = if index < headers.len() {
                ("th", Weight::Implied)
            } else {
                ("td", Weight::Kept)
            };
            out.push_str("<tr>");
            for (column, cell) in row {
                let above = index.checked_sub(1).and_then(|i| grid[i].get(column));
                if joins(above.copied(), cell) {
                    continue;
                }
                let below = grid[index..].windows(2).take_while(|pair| {
                    pair[1]
                        .get(column)
                        .is_some_and(|next| joins(pair[0].get(column).copied(), next))
                });
                let rows = 1 + below.count();
                out.push('<');
                out.push_str(name);
                for (attribute, span) in [("rowspan", rows), ("colspan", cell.col_span)] {
                    if span > 1 {
                        write!(out, " {attribute}=\"{span}\"").map_err(io::Error::other)?;
                    }
                }
                out.push('>');
                for (order, p) in contents(cell).enumerate() {
                    if order > 0 {
                        out.push_str("<br>");
                    }
                    out.push_str(&Inline::new(&p.runs, weight)?.html(&self.pictures)?);
                }
                write!(out, "</{name}>").map_err(io::Error::other)?;
            }
            out.push_str("</tr>\n");
            if head && index + 1 == headers.len() {
                out.push_str("</thead>\n<tbody>\n");
            }
        }
        if head {
            out.push_str("</tbody>\n");
        }
        out.push_str("</table>");
        Ok(out)
    }
}

fn rule(out: &mut String, columns: usize) {
    out.push_str("\n|");
    out.push_str(&" --- |".repeat(columns));
}

/// 各儲存格的起始欄。
fn starts(row: &crate::model::Row) -> BTreeMap<usize, &Cell> {
    let mut column = 0_usize;
    let cells = row.cells.iter().map(|cell| {
        let start = column;
        column = column.saturating_add(cell.col_span.max(1));
        (start, cell)
    });
    cells.collect()
}

/// 與上方的儲存格屬於同一個合併範圍。
fn joins(above: Option<&Cell>, cell: &Cell) -> bool {
    cell.vmerge == VMerge::Continue
        && above
            .is_some_and(|above| above.vmerge != VMerge::None && above.col_span == cell.col_span)
}

/// 有內容的段落。
fn contents(cell: &Cell) -> impl Iterator<Item = &Paragraph> {
    cell.paragraphs.iter().filter(|p| !p.is_blank())
}

/// 可用 GFM 語法完整表達的表格。
fn simple(table: &Table) -> bool {
    let columns = table.col_widths.len();
    let plain = |cell: &Cell| {
        cell.col_span == 1
            && cell.vmerge == VMerge::None
            && contents(cell).count() <= 1
            && contents(cell)
                .flat_map(|p| &p.runs)
                .all(|run| !matches!(run.kind, RunKind::Figure(_)))
    };
    columns > 0
        && !table.rows.is_empty()
        && table.header_rows <= 1
        && table
            .rows
            .iter()
            .all(|row| row.cells.len() == columns && row.cells.iter().all(plain))
}

/// 固定位置的內容，以及應該插在第幾個區塊之前。
fn floats(page: &PageLayout) -> Vec<(usize, &Figure)> {
    let extents: Vec<(f32, f32)> = page.blocks.iter().map(flow::extent).collect();
    let gap = |figure: &Figure| {
        let top = figure.bbox.y0;
        let distance = |gap: usize| {
            let above = gap.checked_sub(1).and_then(|index| extents.get(index));
            let above = above.map_or(f32::INFINITY, |(y, height)| (top - y - height).abs());
            let below = extents.get(gap).map_or(f32::INFINITY, |(y, _)| y - top);
            above.min(below.abs())
        };
        (0..=extents.len())
            .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
            .unwrap_or(0)
    };
    let mut found: Vec<_> = page
        .floats
        .iter()
        .map(|figure| (gap(figure), figure))
        .collect();
    found.sort_by(|(a, first), (b, second)| {
        let (first, second) = (first.bbox, second.bbox);
        a.cmp(b)
            .then(first.y0.total_cmp(&second.y0))
            .then(first.x0.total_cmp(&second.x0))
    });
    found
}
