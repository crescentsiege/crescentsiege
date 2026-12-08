//! The war board (§4).

use cs_formats::table::{Table, Value};

#[derive(Default)]
pub(crate) struct Board {
    pub npc: Option<u32>,
    pub sections: Vec<crate::session::war::BoardSection>,
    pub opening: bool,
}

pub(crate) struct Cell<'a> {
    pub path: String,
    pub text: String,
    pub symbol: Option<&'a crate::session::war::ClanTag>,
    pub mark: bool,
    pub value: Option<(&'a str, i64)>,
}

impl Board {
    pub fn cells<'a>(&'a self, table: Option<&'a Table>, padded: bool) -> Vec<Cell<'a>> {
        let mut cells = Vec::new();
        for section in table.into_iter().flat_map(Table::rows) {
            let (Some(Value::Str(group)), Some(Value::Str(prefix)), Some(Value::UInt(rows))) =
                (section.get("group"), section.get("prefix"), section.get("rows"))
            else {
                continue;
            };
            let data = self
                .sections
                .iter()
                .find(|entry| section.get("section") == Some(Value::UInt(entry.section.into())));
            for index in 0..rows {
                let suffix = if section.get("numbered") == Some(Value::Bool(false)) {
                    String::new()
                } else {
                    format!("_{}", super::number(index, padded))
                };
                let row = data.and_then(|entry| entry.rows.iter().find(|row| u64::from(row.row) == index));
                for role in ["id", "clan", "work", "mark"] {
                    let path = format!("{group}/{prefix}{role}{suffix}");
                    let text = match role {
                        "id" => row.map(|row| row.name.clone()),
                        "clan" => row
                            .and_then(|row| row.clan.as_ref())
                            .map(|clan| clan.name.clone()),
                        "work" => None,
                        _ => Some(String::new()),
                    }
                    .unwrap_or_default();
                    cells.push(Cell {
                        path,
                        text,
                        symbol: if role == "mark" {
                            row.and_then(|row| row.clan.as_ref())
                                .filter(|clan| clan.clan != 0 && clan.symbol != 0)
                        } else {
                            None
                        },
                        mark: role == "mark",
                        value: (role == "work")
                            .then(|| {
                                let value = row?.value.filter(|value| *value != 0)?;
                                let text = crate::m10::map::column(section.get("value_text"))?;
                                Some((text, value))
                            })
                            .flatten(),
                    });
                }
            }
        }
        cells
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::table::{KeyRef, Lookup, Table, source};

    use super::Board;
    use crate::session::war::{BoardRow, BoardSection, ClanTag};

    fn sections() -> Table {
        let tables = cs_profile::engine::engine_tables().unwrap();
        let schema = tables.get("board_sections").unwrap();
        let compiled = source::compile_with_schema(
            schema,
            "tables/board_sections.toml",
            b"[[row]]\nsection=1\ngroup='left'\nprefix='a_'\nrows=2\nvalue_text='board.value'\n\
              [[row]]\nsection=2\ngroup='right'\nnumbered=false\nrows=1",
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        Table::from_bytes_expecting(&compiled.bytes, schema).unwrap()
    }

    fn row(row: u8, name: &str, symbol: Option<u16>, value: Option<i64>) -> BoardRow {
        BoardRow {
            row,
            name: name.into(),
            clan: symbol.map(|symbol| ClanTag {
                clan: 9,
                name: "Harbor".into(),
                symbol,
            }),
            value,
        }
    }

    // WKC-041: rows match by section and zero-based row (not arrival order), `{suffix}` is `_{n}` only for
    // numbered sections, empty and unfilled cells are blank, the symbol needs a non-zero clan and version, the work
    // cell needs both a non-zero value and a `value_text`, and unknown sections or rows outside the layout use no
    // controls.
    #[test]
    fn t_wkc_041_cells_match_rows_by_index_and_hide_empty_values() {
        let table = sections();
        let board = Board {
            npc: Some(4),
            sections: vec![
                BoardSection {
                    section: 7,
                    rows: vec![row(0, "Unknown section", Some(3), Some(1))],
                },
                BoardSection {
                    section: 1,
                    rows: vec![
                        row(5, "Outside", Some(3), Some(9)),
                        row(1, "Second", Some(3), Some(-5)),
                        row(0, "First", Some(0), Some(0)),
                    ],
                },
                BoardSection {
                    section: 2,
                    rows: vec![row(0, "Solo", None, Some(4))],
                },
            ],
            opening: false,
        };
        let cells: Vec<_> = board
            .cells(Some(&table), false)
            .into_iter()
            .map(|cell| (cell.path, cell.text, cell.mark, cell.symbol.is_some(), cell.value))
            .collect();
        let cell = |path: &str, text: &str, mark, symbol, value| {
            (path.to_owned(), text.to_owned(), mark, symbol, value)
        };
        assert_eq!(
            cells,
            [
                cell("left/a_id_0", "First", false, false, None),
                cell("left/a_clan_0", "Harbor", false, false, None),
                cell("left/a_work_0", "", false, false, None),
                cell("left/a_mark_0", "", true, false, None),
                cell("left/a_id_1", "Second", false, false, None),
                cell("left/a_clan_1", "Harbor", false, false, None),
                cell("left/a_work_1", "", false, false, Some(("board.value", -5))),
                cell("left/a_mark_1", "", true, true, None),
                cell("right/id", "Solo", false, false, None),
                cell("right/clan", "", false, false, None),
                cell("right/work", "", false, false, None),
                cell("right/mark", "", true, false, None),
            ]
        );
        let padded: Vec<_> = board
            .cells(Some(&table), true)
            .into_iter()
            .map(|cell| cell.path)
            .take(2)
            .collect();
        assert_eq!(padded, ["left/a_id_00", "left/a_clan_00"]);
        assert!(
            Board::default()
                .cells(Some(&table), false)
                .iter()
                .all(|cell| cell.text.is_empty() && cell.symbol.is_none() && cell.value.is_none())
        );
        assert!(board.cells(None, false).is_empty());
    }
}
