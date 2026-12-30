//! Workbooks in the five formats, built here byte by byte.
//!
//! Ordinary ones must read value by value as expected; the same values were read with the
//! `calamine` 0.37 that the engine's own manifest asks for. Crafted ones, which stopped the
//! program with that version, must end in an error, whichever way they come in.

use serde_json::{json, Value};
use statcraft_io::{load_excel_from_path, RawDataType, RawValue};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const FORMATS: [&str; 5] = ["xls", "xlsx", "xlsm", "xlsb", "ods"];

/// A cell. Dates are serial numbers with a cell format: 1 is the built-in date, 3 a custom one.
#[derive(Clone, Copy)]
enum Cell {
    Text(&'static str),
    Number(f64),
    Integer(i32),
    Date(f64, u16, &'static str),
    Percent(f64),
    Bool(bool),
    DivisionByZero,
    Empty,
}
use Cell::*;

type Rows = Vec<Vec<Cell>>;

/// Two sheets with a number, a date, a percentage, an empty column, numbers stored as text,
/// a text, a truth value, an error and an integer.
fn sheets() -> Vec<(&'static str, Rows)> {
    let names = [
        "x", "date", "pct", "none", "digits", "word", "flag", "err", "int",
    ];
    let first = vec![
        names.map(Text).to_vec(),
        vec![
            Number(0.123456789012345),
            Date(45000., 1, "2023-03-15"),
            Percent(0.125),
            Empty,
            Text("12.5"),
            Text("north"),
            Bool(true),
            Number(1.),
            Integer(-7),
        ],
        vec![
            Number(-1e-300),
            Date(45000.5, 3, "2023-03-15T12:00:00"),
            Percent(1.07),
            Empty,
            Text(" 7 "),
            Text("é & <south>"),
            Bool(false),
            DivisionByZero,
            Integer(44197),
        ],
        vec![
            Number(1e15),
            Empty,
            Percent(-0.005),
            Empty,
            Text("NA"),
            Empty,
            Empty,
            Number(3.),
            Integer(0),
        ],
    ];
    let second = vec![vec![Text("n")], vec![Number(7.25)], vec![Number(8.5)]];
    vec![("first", first), ("second sheet", second)]
}

fn archive(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The relationships of a workbook to its sheets, in either Office zip format.
fn relationships(count: usize, suffix: &str) -> Vec<u8> {
    let sheets: String = (1..=count)
        .map(|i| {
            format!(
                r#"<Relationship Id="r{i}" Type="{RELATIONSHIPS}/worksheet" Target="worksheets/sheet{i}.{suffix}"/>"#
            )
        })
        .collect();
    format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{sheets}</Relationships>"#).into()
}

fn xlsx(sheets: &[(&str, Rows)], custom_format: &str) -> Vec<u8> {
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let list: String = (1..)
        .zip(sheets)
        .map(|(i, (name, _))| format!(r#"<sheet name="{name}" sheetId="{i}" r:id="r{i}"/>"#))
        .collect();
    let mut parts = vec![
        ("_rels/.rels".to_owned(), format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r" Type="{RELATIONSHIPS}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#).into()),
        ("xl/workbook.xml".into(), format!(r#"<workbook xmlns="{MAIN}" xmlns:r="{RELATIONSHIPS}"><sheets>{list}</sheets></workbook>"#).into()),
        ("xl/_rels/workbook.xml.rels".into(), relationships(sheets.len(), "xml")),
        ("xl/styles.xml".into(), format!(r#"<styleSheet xmlns="{MAIN}"><numFmts count="1"><numFmt numFmtId="164" formatCode="{custom_format}"/></numFmts><cellXfs count="4"><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="9"/><xf numFmtId="164"/></cellXfs></styleSheet>"#).into()),
    ];
    for (i, (_, rows)) in (1..).zip(sheets) {
        let mut data = String::new();
        for (y, row) in (1..).zip(rows) {
            data += &format!(r#"<row r="{y}">"#);
            for (x, cell) in ('A'..).zip(row) {
                let number =
                    |style: u16, v: String| format!(r#"<c r="{x}{y}" s="{style}"><v>{v}</v></c>"#);
                data += &match cell {
                    Text(t) => format!(
                        r#"<c r="{x}{y}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                        escaped(t)
                    ),
                    Number(v) => number(0, format!("{v:e}")),
                    Integer(v) => number(0, v.to_string()),
                    Date(v, style, _) => number(*style, v.to_string()),
                    Percent(v) => number(2, v.to_string()),
                    Bool(b) => format!(r#"<c r="{x}{y}" t="b"><v>{}</v></c>"#, u8::from(*b)),
                    DivisionByZero => format!(r#"<c r="{x}{y}" t="e"><v>#DIV/0!</v></c>"#),
                    Empty => String::new(),
                };
            }
            data += "</row>";
        }
        parts.push((
            format!("xl/worksheets/sheet{i}.xml"),
            format!(r#"<worksheet xmlns="{MAIN}"><sheetData>{data}</sheetData></worksheet>"#)
                .into(),
        ));
    }
    let parts: Vec<_> = parts.iter().map(|(n, b)| (&n[..], b.clone())).collect();
    archive(&parts)
}

/// An error cell is as LibreOffice writes it: a text with an empty value that shows the error.
fn ods(sheets: &[(&str, Rows)]) -> Vec<u8> {
    let mut tables = String::new();
    for (name, rows) in sheets {
        tables += &format!(r#"<table:table table:name="{name}">"#);
        for row in rows {
            tables += "<table:table-row>";
            for cell in row {
                let number = |kind: &str, v: String| {
                    format!(r#"<table:table-cell office:value-type="{kind}" office:value="{v}"/>"#)
                };
                tables += &match cell {
                    Text(t) => {
                        // A space at either end needs an element of its own.
                        let space = |yes| if yes { "<text:s/>" } else { "" };
                        format!(
                            r#"<table:table-cell office:value-type="string"><text:p>{}{}{}</text:p></table:table-cell>"#,
                            space(t.starts_with(' ')), escaped(t.trim()), space(t.ends_with(' '))
                        )
                    }
                    Number(v) => number("float", format!("{v:e}")),
                    Integer(v) => number("float", v.to_string()),
                    Date(_, _, iso) => format!(r#"<table:table-cell office:value-type="date" office:date-value="{iso}"/>"#),
                    Percent(v) => number("percentage", v.to_string()),
                    Bool(b) => format!(r#"<table:table-cell office:value-type="boolean" office:boolean-value="{b}"/>"#),
                    DivisionByZero => r#"<table:table-cell office:value-type="string" office:string-value="" calcext:value-type="error"><text:p>#DIV/0!</text:p></table:table-cell>"#.into(),
                    Empty => "<table:table-cell/>".into(),
                };
            }
            tables += "</table:table-row>";
        }
        tables += "</table:table>";
    }
    ods_with(&tables)
}

fn ods_with(tables: &str) -> Vec<u8> {
    const NS: &str = "urn:oasis:names:tc:opendocument:xmlns";
    let content = format!(
        r#"<office:document-content xmlns:office="{NS}:office:1.0" xmlns:table="{NS}:table:1.0" xmlns:text="{NS}:text:1.0" xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0"><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
    );
    let mimetype = b"application/vnd.oasis.opendocument.spreadsheet".to_vec();
    let manifest = format!(r#"<manifest:manifest xmlns:manifest="{NS}:manifest:1.0"/>"#);
    archive(&[
        ("mimetype", mimetype),
        ("META-INF/manifest.xml", manifest.into()),
        ("content.xml", content.into()),
    ])
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn xlsb(sheets: &[(&str, Rows)]) -> Vec<u8> {
    /// Type and length in seven-bit groups, then the bytes.
    fn record(out: &mut Vec<u8>, kind: u16, body: &[u8]) {
        for mut value in [usize::from(kind), body.len()] {
            while value > 0x7f {
                out.push(value as u8 | 0x80);
                value >>= 7;
            }
            out.push(value as u8);
        }
        out.extend(body);
    }
    fn wide(text: &str) -> Vec<u8> {
        let units = text.encode_utf16().count() as u32;
        [&units.to_le_bytes()[..], &utf16(text)].concat()
    }
    let mut book = vec![];
    record(&mut book, 0x83, &[]);
    record(&mut book, 0x8f, &[]);
    for (i, (name, _)) in (1u32..).zip(sheets) {
        let head = [0u32.to_le_bytes(), i.to_le_bytes()].concat();
        record(
            &mut book,
            0x9c,
            &[head, wide(&format!("r{i}")), wide(name)].concat(),
        );
    }
    record(&mut book, 0x90, &[]);
    record(&mut book, 0x9d, &[0; 26]);
    record(&mut book, 0x84, &[]);
    let mut styles = vec![];
    record(&mut styles, 0x267, &1u32.to_le_bytes());
    record(
        &mut styles,
        0x2c,
        &[&164u16.to_le_bytes()[..], &wide("yyyy-mm-dd hh:mm")].concat(),
    );
    record(&mut styles, 0x268, &[]);
    record(&mut styles, 0x269, &4u32.to_le_bytes());
    for format in [0u16, 14, 9, 164] {
        let mut body = [0; 16];
        body[2..4].copy_from_slice(&format.to_le_bytes());
        record(&mut styles, 0x2f, &body);
    }
    record(&mut styles, 0x26a, &[]);
    let mut parts = vec![
        ("xl/workbook.bin".to_owned(), book),
        (
            "xl/_rels/workbook.bin.rels".into(),
            relationships(sheets.len(), "bin"),
        ),
        ("xl/styles.bin".into(), styles),
    ];
    for (i, (_, rows)) in (1..).zip(sheets) {
        let mut data = vec![];
        record(&mut data, 0x81, &[]);
        let last = [0, rows.len() as u32 - 1, 0, rows[0].len() as u32 - 1];
        record(&mut data, 0x94, &last.map(u32::to_le_bytes).concat());
        record(&mut data, 0x91, &[]);
        for (y, row) in (0u32..).zip(rows) {
            record(&mut data, 0, &[&y.to_le_bytes()[..], &[0; 13]].concat());
            for (x, cell) in (0u32..).zip(row) {
                let mut put = |kind, style: u32, value: &[u8]| {
                    let head = [x.to_le_bytes(), style.to_le_bytes()].concat();
                    record(&mut data, kind, &[&head[..], value].concat());
                };
                match cell {
                    Text(t) => put(6, 0, &wide(t)),
                    Number(v) => put(5, 0, &v.to_le_bytes()),
                    Integer(v) => put(2, 0, &(v << 2 | 2).to_le_bytes()),
                    Date(v, style, _) => put(5, (*style).into(), &v.to_le_bytes()),
                    Percent(v) => put(5, 2, &v.to_le_bytes()),
                    Bool(b) => put(4, 0, &[u8::from(*b)]),
                    DivisionByZero => put(3, 0, &[7]),
                    Empty => put(1, 0, &[]),
                }
            }
        }
        record(&mut data, 0x92, &[]);
        record(&mut data, 0x82, &[]);
        parts.push((format!("xl/worksheets/sheet{i}.bin"), data));
    }
    let parts: Vec<_> = parts.iter().map(|(n, b)| (&n[..], b.clone())).collect();
    archive(&parts)
}

/// `damage` replaces the offset of the first sheet in the workbook stream.
fn xls(sheets: &[(&str, Rows)], damage: Option<u32>) -> Vec<u8> {
    fn record(out: &mut Vec<u8>, kind: u16, body: &[u8]) {
        out.extend(kind.to_le_bytes());
        out.extend((body.len() as u16).to_le_bytes());
        out.extend(body);
    }
    fn start(kind: u16) -> Vec<u8> {
        let mut out = vec![];
        let body = [0x600, kind, 0x0dbb, 0x07cc, 0, 0, 0x600, 0].map(u16::to_le_bytes);
        record(&mut out, 0x809, &body.concat());
        out
    }
    let mut strings: Vec<&str> = vec![];
    let mut bodies = vec![];
    for (_, rows) in sheets {
        let mut data = start(0x10);
        let mut size = [0, rows.len() as u32].map(u32::to_le_bytes).concat();
        size.extend([0, rows[0].len() as u16, 0].map(u16::to_le_bytes).concat());
        record(&mut data, 0x200, &size);
        for (y, row) in (0u16..).zip(rows) {
            for (x, cell) in (0u16..).zip(row) {
                let mut put = |kind, style, value: &[u8]| {
                    let head = [y, x, style].map(u16::to_le_bytes).concat();
                    record(&mut data, kind, &[&head[..], value].concat());
                };
                match cell {
                    Text(t) => {
                        put(0xfd, 0, &(strings.len() as u32).to_le_bytes());
                        strings.push(t);
                    }
                    Number(v) => put(0x203, 0, &v.to_le_bytes()),
                    Integer(v) => put(0x27e, 0, &(v << 2 | 2).to_le_bytes()),
                    Date(v, style, _) => put(0x203, *style, &v.to_le_bytes()),
                    Percent(v) => put(0x203, 2, &v.to_le_bytes()),
                    Bool(b) => put(0x205, 0, &[u8::from(*b), 0]),
                    DivisionByZero => put(0x205, 0, &[7, 1]),
                    Empty => put(0x201, 0, &[]),
                }
            }
        }
        record(&mut data, 0x0a, &[]);
        bodies.push(data);
    }
    // The offsets are known once the length of the first part is: write it twice.
    let mut book = vec![];
    for _ in 0..2 {
        let mut offset = book.len();
        book = start(5);
        record(&mut book, 0x42, &1200u16.to_le_bytes());
        record(&mut book, 0x22, &[0, 0]);
        let custom = "yyyy-mm-dd hh:mm";
        let mut format = [164, custom.len() as u16].map(u16::to_le_bytes).concat();
        format.push(0);
        format.extend(custom.bytes());
        record(&mut book, 0x41e, &format);
        for id in [0u16, 14, 9, 164] {
            let mut body = [0; 20];
            body[2..4].copy_from_slice(&id.to_le_bytes());
            record(&mut book, 0xe0, &body);
        }
        for ((name, _), data) in sheets.iter().zip(&bodies) {
            let at = damage.filter(|_| data == &bodies[0]);
            let mut body = at.unwrap_or(offset as u32).to_le_bytes().to_vec();
            body.extend([0, 0, name.len() as u8, 0]);
            body.extend(name.bytes());
            record(&mut book, 0x85, &body);
            offset += data.len();
        }
        let mut table = [strings.len() as u32; 2].map(u32::to_le_bytes).concat();
        for text in &strings {
            table.extend((text.encode_utf16().count() as u16).to_le_bytes());
            table.push(1);
            table.extend(utf16(text));
        }
        record(&mut book, 0xfc, &table);
        record(&mut book, 0x0a, &[]);
    }
    book.extend(bodies.concat());
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    let mut stream = file.create_stream("/Workbook").unwrap();
    stream.write_all(&book).unwrap();
    drop(stream);
    file.into_inner().into_inner()
}

fn build(format: &str, sheets: &[(&str, Rows)]) -> Vec<u8> {
    match format {
        "xls" => xls(sheets, None),
        "xlsb" => xlsb(sheets),
        "ods" => ods(sheets),
        _ => xlsx(sheets, "yyyy-mm-dd hh:mm"),
    }
}

/// A fresh directory for one test.
struct Dir(PathBuf);

impl Dir {
    fn new(test: &str) -> Self {
        let name = format!("statcraft-run-{test}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run a script on `data` with 2 GB of address space and 20 seconds. The status is `None` when
/// a signal ended the program, as it does when an allocation fails.
fn run(data: &Path, script: &str, extra: &[&str]) -> (Option<i32>, String, String) {
    let mut child = Command::new("sh")
        .args([
            "-c",
            r#"ulimit -v 2000000 && ulimit -c 0 && exec "$@""#,
            "sh",
        ])
        .args([env!("CARGO_BIN_EXE_statcraft-run"), "run"])
        .arg(data)
        .arg("-")
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A run that has ended closes the pipe.
    let _ = child.stdin.take().unwrap().write_all(script.as_bytes());
    // Less than a pipe holds, in every test here.
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            panic!("still running after 20 seconds: {data:?} {script}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (mut out, mut err) = (String::new(), String::new());
    child.stdout.unwrap().read_to_string(&mut out).unwrap();
    child.stderr.unwrap().read_to_string(&mut err).unwrap();
    (status.code(), out, err)
}

fn import(path: &Path) -> String {
    let path = json!({ "file_path": path });
    format!("RUN COMMAND \"data.import_excel\" {path}.\n")
}

#[test]
fn the_five_formats_read_value_by_value() {
    let dir = Dir::new("values");
    let number = |v: &[f64]| {
        (
            RawDataType::Numeric,
            v.iter().map(|v| RawValue::Number(*v)).collect::<Vec<_>>(),
        )
    };
    let text = |v: &[&str]| {
        (
            RawDataType::Text,
            v.iter()
                .map(|v| RawValue::Text((*v).into()))
                .collect::<Vec<_>>(),
        )
    };
    let gap = |mut column: (RawDataType, Vec<RawValue>), rows: &[usize]| {
        for row in rows {
            column.1.insert(*row, RawValue::Null);
        }
        column
    };
    for format in FORMATS {
        let path = dir.file(&format!("book.{format}"), &build(format, &sheets()));
        let table = load_excel_from_path(&path, Some("first")).unwrap();
        assert_eq!(table.row_count, 3, "{format}");
        // A date reaches the engine as text: its serial number, or what an .ods file holds.
        let dates = if format == "ods" {
            ["2023-03-15", "2023-03-15T12:00:00"]
        } else {
            ["45000", "45000.5"]
        };
        let expected = [
            ("x", number(&[0.123456789012345, -1e-300, 1e15])),
            ("date", gap(text(&dates), &[2])),
            ("pct", number(&[0.125, 1.07, -0.005])),
            ("none", gap(number(&[]), &[0, 1, 2])),
            ("digits", gap(number(&[12.5, 7.]), &[2])),
            ("word", gap(text(&["north", "é & <south>"]), &[2])),
            ("flag", gap(number(&[1., 0.]), &[2])),
            ("err", gap(number(&[1., 3.]), &[1])),
            ("int", number(&[-7., 44197., 0.])),
        ];
        assert_eq!(table.columns.len(), expected.len(), "{format}");
        for (column, (name, (data_type, values))) in table.columns.iter().zip(expected) {
            assert_eq!(column.name, name, "{format}");
            assert_eq!(column.data_type, data_type, "{format} {name}");
            assert_eq!(column.values, values, "{format} {name}");
        }
        let table = load_excel_from_path(&path, Some("second sheet")).unwrap();
        assert_eq!(table.columns[0].values, number(&[7.25, 8.5]).1, "{format}");
        assert!(load_excel_from_path(&path, Some("third")).is_err());
    }
}

#[test]
fn statistics_are_the_same_from_every_format() {
    let dir = Dir::new("statistics");
    let csv = dir.file("start.csv", b"x\n1\n");
    let columns = ["x", "pct", "digits", "flag", "err", "int"];
    let describe = format!("DESCRIPTIVES /VARIABLES={}.\n", columns.join(" "));
    let result = |out: &str| {
        let data: Value = serde_json::from_str(out).unwrap();
        data["results"].as_array().unwrap().last().unwrap()["result"].clone()
    };
    let mut seen: Vec<Value> = vec![];
    for format in FORMATS {
        let path = dir.file(&format!("book.{format}"), &build(format, &sheets()));
        let (status, out, err) = run(&csv, &(import(&path) + &describe), &[]);
        assert_eq!(status, Some(0), "{format}: {err}");
        seen.push(result(&out));
        // The runner takes four of the five as its data file.
        if format != "xlsb" {
            let (status, out, err) = run(&path, &describe, &["--sheet", "first"]);
            assert_eq!(status, Some(0), "{format}: {err}");
            seen.push(result(&out));
        }
    }
    for other in &seen {
        assert_eq!(other, &seen[0]);
    }
    let mean = |i: usize| seen[0][i]["mean"].as_f64().unwrap();
    for (i, expected) in [
        (0, (0.123456789012345 + 1e15) / 3.),
        (1, (0.125 + 1.07 - 0.005) / 3.),
        (2, 9.75),
        (3, 0.5),
        (4, 2.),
        (5, 44190. / 3.),
    ] {
        let difference = (mean(i) - expected).abs();
        assert!(
            difference <= expected.abs() * 1e-15,
            "{} {}",
            columns[i],
            mean(i)
        );
    }
}

/// What reads otherwise than with `calamine` 0.37, on purpose, among what a statistic can meet.
/// The README lists the rest.
#[test]
fn known_differences_from_the_engine_as_released() {
    let dir = Dir::new("differences");
    // An error that Excel wrote to an .ods file was a text, which made its column a text.
    let cell = |body: &str| {
        format!("<table:table-row><table:table-cell {body}</table:table-cell></table:table-row>")
    };
    let tables = format!(
        r#"<table:table table:name="a">{}{}{}</table:table>"#,
        cell(r#"office:value-type="string"><text:p>v</text:p>"#),
        cell(r#"office:value-type="float" office:value="2">"#),
        cell(
            r##"office:value-type="error" office:string-value="#DIV/0!"><text:p>#DIV/0!</text:p>"##
        ),
    );
    let path = dir.file("error.ods", &ods_with(&tables));
    let table = load_excel_from_path(path, None).unwrap();
    assert_eq!(table.columns[0].data_type, RawDataType::Numeric);
    let expected = [RawValue::Number(2.), RawValue::Null];
    assert_eq!(table.columns[0].values, expected);
    // A number format of a weekday or an era alone was not a date. An unquoted unit or
    // currency that contains such a letter is one now, too.
    let rows = vec![vec![Text("v")], vec![Date(45000., 3, "")]];
    for (format, date) in [
        ("aaa", true),
        ("0 g", true),
        ("0 kg", true),
        ("EUR 0", true),
        ("0 &quot;g&quot;", false),
        ("0.00E+00", false),
        ("General", false),
    ] {
        let path = dir.file("format.xlsx", &xlsx(&[("a", rows.clone())], format));
        let table = load_excel_from_path(path, None).unwrap();
        let expected = if date {
            RawValue::Text("45000".into())
        } else {
            RawValue::Number(45000.)
        };
        assert_eq!(table.columns[0].values, [expected], "{format}");
    }
}

/// What a warning gives to run: the end of its line, from the first command on.
fn remedy(warning: &str) -> &str {
    let at = ["RUN COMMAND", "COMPUTE"]
        .iter()
        .filter_map(|command| warning.find(command))
        .min();
    &warning[at.expect(warning)..]
}

/// The names of the columns that are warned of, in order.
fn warned(err: &str) -> Vec<&str> {
    err.lines()
        .map(|line| {
            assert!(line.starts_with("statcraft-run: warning: "), "{line}");
            let rest = line.split_once(": column ").expect(line).1;
            rest.split_once(' ').unwrap().0
        })
        .collect()
}

/// A script that takes a file, by each of the three commands that open a workbook.
fn script_routes(path: &Path) -> [(&'static str, String); 3] {
    let quoted = path.to_str().unwrap();
    [
        ("import", import(path)),
        (
            "ADD FILES",
            format!("ADD FILES /FILE=* /FILE='{quoted}'.\n"),
        ),
        (
            "MATCH FILES",
            format!("MATCH FILES /FILE=* /FILE='{quoted}'.\n"),
        ),
    ]
}

/// The number formats with an unquoted unit, and the same with the unit in quotes.
const UNITS: [(&str, &str); 3] = [
    ("0 kg", "0 &quot;kg&quot;"),
    ("0.00 mg", "0.00 &quot;mg&quot;"),
    ("EUR 0", "&quot;EUR&quot; 0"),
];

#[test]
fn numbers_read_as_dates_give_a_warning_by_every_way_in() {
    let dir = Dir::new("warning");
    let csv = dir.file("start.csv", b"start\n1\n");
    let rows = vec![
        ["mass", "day", "plain", "word", "none", "mixed", "digits"]
            .map(Text)
            .to_vec(),
        vec![
            Date(10., 3, ""),
            Date(45000., 1, ""),
            Number(1.),
            Text("north"),
            Empty,
            Date(1., 3, ""),
            Text("7"),
        ],
        vec![
            Empty,
            Date(45001.5, 1, ""),
            Number(2.),
            Empty,
            Empty,
            Text("below 1"),
            Text("8"),
        ],
    ];
    for (unit, quoted) in UNITS {
        for (format, expected) in [(unit, vec!["mass", "day"]), (quoted, vec!["day"])] {
            for extension in ["xlsx", "XLSX"] {
                let book = xlsx(&[("a", rows.clone())], format);
                let path = dir.file(&format!("units.{extension}"), &book);
                let mut runs = vec![("data file", run(&path, "CODEBOOK.\n", &[]))];
                for (way, script) in script_routes(&path) {
                    runs.push((way, run(&csv, &script, &[])));
                }
                for (way, (status, out, err)) in runs {
                    assert_eq!(status, Some(0), "{way}: {err}");
                    assert_eq!(warned(&err), expected, "{way}, {format}");
                    // Nothing of the warning is in what a program reads.
                    let result: Value = serde_json::from_str(&out).unwrap();
                    assert!(result["results"].is_array() && !out.contains("read as dates"));
                }
            }
        }
    }
    // The other formats have real dates only, here; in an .ods file these are no numbers.
    for format in FORMATS {
        let path = dir.file(&format!("dates.{format}"), &build(format, &sheets()));
        let (status, _, err) = run(&csv, &import(&path), &[]);
        assert_eq!(status, Some(0), "{format}: {err}");
        let expected: &[&str] = if format == "ods" { &[] } else { &["date"] };
        assert_eq!(warned(&err), expected, "{format}");
    }
}

/// The lines in a warning run as they stand and give what a quoted unit gives, which is what
/// both gave with `calamine` 0.37.
#[test]
fn the_syntax_in_a_warning_restores_the_numbers() {
    let dir = Dir::new("remedy");
    let saved = dir.0.join("saved.csv");
    // The one column that comes last, after a script and a save.
    let last_column = |data: &Path, script: &str| -> Vec<Option<f64>> {
        let save = format!("{script}\nSAVE OUTFILE='{}'.\n", saved.display());
        let (status, _, err) = run(data, &save, &[]);
        assert_eq!(status, Some(0), "{err}");
        let text = fs::read_to_string(&saved).unwrap();
        let last = |line: &str| line.rsplit(',').next().unwrap().parse().ok();
        text.lines().skip(1).map(last).collect()
    };
    let numbers = [10., 9., 2.5];
    let book = |name: &'static str, format: &str| {
        let mut rows = vec![vec![Text(name), Text("X_N"), Text("row")]];
        for (i, v) in numbers.iter().enumerate() {
            rows.push(vec![Date(*v, 3, ""), Number(0.), Number(i as f64)]);
        }
        xlsx(&[("a", rows)], format)
    };
    // A plain name; one whose new name is taken; two that an expression cannot read.
    for name in ["mass", "x", "größe", "and"] {
        let path = dir.file("unit.xlsx", &book(name, "0 kg"));
        let (_, _, err) = run(&path, "CODEBOOK.\n", &[]);
        let fix = remedy(&err).trim_end();
        let new = fix.rsplit_once("COMPUTE ").unwrap().1;
        let new = new.split_once('=').unwrap().0;
        let sorted = last_column(&path, &format!("{fix}\nSORT CASES BY {new}."));
        assert_eq!(sorted, [2.5, 9., 10.].map(Some), "{fix}");
        // The new variable replaces nothing.
        let (_, out, _) = run(&path, &format!("{fix}\nDESCRIPTIVES /VARIABLES=X_N."), &[]);
        let out: Value = serde_json::from_str(&out).unwrap();
        let result = out["results"].as_array().unwrap().last().unwrap();
        assert_eq!(result["result"][0]["max"], 0., "{fix}");
    }
    // The lines for two columns run in one script, though their names differ in no ASCII letter.
    let rows = vec![
        vec![Text("Масса"), Text("Длина")],
        vec![Date(10., 3, ""), Date(4., 3, "")],
        vec![Date(9., 3, ""), Date(3., 3, "")],
    ];
    let path = dir.file("two.xlsx", &xlsx(&[("a", rows)], "0 kg"));
    let (_, _, err) = run(&path, "CODEBOOK.\n", &[]);
    let fixes: Vec<&str> = err.lines().map(remedy).collect();
    assert_eq!(fixes.len(), 2, "{err}");
    let mut script = fixes.join("\n");
    for fix in &fixes {
        let new = fix.rsplit_once("COMPUTE ").unwrap().1;
        let new = new.split_once('=').unwrap().0;
        script += &format!("\nDESCRIPTIVES /VARIABLES={new}.");
    }
    let (status, out, err) = run(&path, &script, &[]);
    assert_eq!(status, Some(0), "{script}: {err}");
    let out: Value = serde_json::from_str(&out).unwrap();
    let results = out["results"].as_array().unwrap();
    let means = [2, 1].map(|i| &results[results.len() - i]["result"][0]["mean"]);
    assert_eq!(means, [9.5, 3.5], "{script}");

    let unit = dir.file("unit.xlsx", &book("mass", "0 kg"));
    let quoted = dir.file("quoted.xlsx", &book("mass", "0 &quot;kg&quot;"));
    let numeric = last_column(&quoted, "SORT CASES BY mass.");
    assert_eq!(numeric, [2., 1., 0.].map(Some));
    let as_text = last_column(&unit, "SORT CASES BY mass.");
    assert_ne!(as_text, numeric);

    // The workbook as the second file of a merge, by its key.
    let csv = dir.file("keys.csv", b"mass\n9\n2.5\n10\n");
    let merge = |file: &Path, key: &str| {
        let file = file.display();
        format!("COMPUTE mass_n=mass.\nMATCH FILES /FILE=* /TABLE='{file}' /BY {key}.")
    };
    let expected = [1., 2., 0.].map(Some);
    assert_eq!(last_column(&csv, &merge(&quoted, "mass")), expected);
    let missed = last_column(&csv, &merge(&unit, "mass"));
    assert_ne!(missed, expected);
    let (_, _, err) = run(&csv, &merge(&unit, "mass"), &[]);
    let stored = dir.0.join("NAME.stc");
    let fix = remedy(&err).replace("NAME.stc", stored.to_str().unwrap());
    let (status, _, err) = run(&unit, &fix, &[]);
    assert_eq!(status, Some(0), "{err}");
    let script = merge(&stored, "mass_n");
    assert_eq!(last_column(&csv, &script), expected);
}

/// A file with many such columns, or with a very long name, does not flood standard error.
#[test]
fn many_columns_and_long_names_keep_the_warnings_short() {
    let dir = Dir::new("many");
    let csv = dir.file("start.csv", b"start\n1\n");
    let names: Vec<&'static str> = (1..=23).map(|i| &*format!("c{i}").leak()).collect();
    for (count, lines) in [(20, 20), (21, 21), (23, 21)] {
        // The columns of the table writer end at Z.
        let head = names[..count].iter().map(|name| Text(name)).collect();
        let rows = vec![head, vec![Date(10., 3, ""); count]];
        let path = dir.file("many.xlsx", &xlsx(&[("a", rows)], "0 kg"));
        let mut runs = vec![run(&path, "CODEBOOK.\n", &[])];
        runs.extend(script_routes(&path).map(|(_, script)| run(&csv, &script, &[])));
        for (status, _, err) in runs {
            assert_eq!(status, Some(0), "{err}");
            assert_eq!(err.lines().count(), lines, "{err}");
            let last = err.lines().last().unwrap();
            let rest = format!(": {} more columns", count.saturating_sub(20));
            assert_eq!(last.contains(&rest), count > 20, "{last}");
            assert_eq!(last.contains("CODEBOOK"), count > 20, "{last}");
        }
    }
    let names: [&'static str; 4] = [
        "m".repeat(64),
        "n".repeat(65),
        "ж".repeat(65),
        "l".repeat(32_767),
    ]
    .map(|name| &*name.leak());
    let cells = [10., 9., 8., 7.].map(|v| Date(v, 3, "")).to_vec();
    let rows = vec![names.map(Text).to_vec(), cells];
    let path = dir.file("long.xlsx", &xlsx(&[("a", rows)], "0 kg"));
    let (_, _, err) = run(&path, "CODEBOOK.\n", &[]);
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines.len(), 4);
    let mut script = String::new();
    for (i, line) in lines.iter().enumerate() {
        assert!(line.len() < 1200, "{line}");
        let fix = remedy(line);
        assert_eq!(
            line.contains("too long for a line of syntax"),
            i > 0,
            "{line}"
        );
        let expected = [names[0], "v2", "v3", "v4"][i];
        let compute = format!("COMPUTE {expected}_n={expected}.");
        assert!(fix.ends_with(&compute), "{line}");
        script += &format!("{fix}\nDESCRIPTIVES /VARIABLES={expected}_n.\n");
    }
    let (status, out, err) = run(&path, &script, &[]);
    assert_eq!(status, Some(0), "{err}");
    let out: Value = serde_json::from_str(&out).unwrap();
    let results = out["results"].as_array().unwrap().iter();
    let means: Vec<f64> = results
        .filter(|r| r["command"] == "DESCRIPTIVES")
        .map(|r| r["result"][0]["mean"].as_f64().unwrap())
        .collect();
    assert_eq!(means, [10., 9., 8., 7.]);
}

/// An OLE2 file whose table of sectors names itself as its own next part (RUSTSEC-2026-0436).
fn endless_ole2() -> Vec<u8> {
    let mut file = vec![0; 1024];
    file[..8].copy_from_slice(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1");
    for (at, value) in [(24, 0x3e), (26, 3), (28, 0xfffe), (30, 9), (32, 6u16)] {
        file[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    for (at, value) in [(44, 1), (56, 4096), (60, 0xffff_fffe), (72, 1u32)] {
        file[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    file[76..512].fill(0xff);
    file
}

#[test]
fn crafted_workbooks_end_in_an_error() {
    let dir = Dir::new("crafted");
    let csv = dir.file("start.csv", b"x\n1\n2\n");
    let mut files = vec![];
    // The content decides, not the name: all of these reach the OLE2 parser.
    for extension in ["xls", "xlsx", "xlsm", "xlsb", "XLSX", "dat"] {
        files.push(dir.file(&format!("ole2.{extension}"), &endless_ole2()));
    }
    // RUSTSEC-2026-0628: a sheet that starts past the end of its stream, ...
    let offset = xls(&sheets(), Some(0x7fff_ffff));
    files.push(dir.file("offset.xls", &offset));
    files.push(dir.file("offset.XLSX", &offset));
    // ... and a cell that asks for two thousand million spaces.
    let spaces = r#"<table:table table:name="a"><table:table-row><table:table-cell office:value-type="string"><text:p>a<text:s text:c="2000000000"/>b</text:p></table:table-cell></table:table-row></table:table>"#;
    files.push(dir.file("spaces.ods", &ods_with(spaces)));
    let mut wrong = vec![];
    for path in &files {
        let name = path.file_name().unwrap().to_str().unwrap();
        let quoted = path.to_str().unwrap();
        let mut runs = vec![("import", run(&csv, &import(path), &[]))];
        let extension = path.extension().unwrap().to_str().unwrap();
        if matches!(extension, "xls" | "xlsx" | "xlsm" | "ods" | "XLSX") {
            let script = "DESCRIPTIVES /VARIABLES=x.\n";
            runs.push(("data file", run(path, script, &[])));
        }
        if matches!(extension, "xls" | "xlsx" | "XLSX") {
            for (way, script) in [
                (
                    "ADD FILES",
                    format!("ADD FILES /FILE=* /FILE='{quoted}'.\n"),
                ),
                (
                    "MATCH FILES",
                    format!("MATCH FILES /FILE=* /FILE='{quoted}' /BY x.\n"),
                ),
            ] {
                runs.push((way, run(&csv, &script, &[])));
            }
        }
        for (way, (status, _, err)) in runs {
            // A cell of spaces may be read, cut short or refused: none stops the program.
            let accepted = status == Some(1) || (name == "spaces.ods" && status == Some(0));
            if !accepted || err.contains("panicked") {
                wrong.push(format!("{name} by {way}: {status:?} {}", err.trim()));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Two cells far apart are a grid that no memory holds. It is refused before it is made.
#[test]
fn a_grid_of_too_many_cells_is_refused() {
    let dir = Dir::new("sparse");
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576"><v>1</v></c></row></sheetData></worksheet>"#;
    let book = xlsx(&[("a", vec![vec![Text("x")]])], "0");
    let mut old = zip::ZipArchive::new(Cursor::new(book)).unwrap();
    let mut parts = vec![];
    for i in 0..old.len() {
        let mut file = old.by_index(i).unwrap();
        let name = file.name().unwrap().to_string();
        let mut bytes = vec![];
        file.read_to_end(&mut bytes).unwrap();
        if name.ends_with("sheet1.xml") {
            bytes = sheet.into();
        }
        parts.push((name, bytes));
    }
    let parts: Vec<_> = parts.iter().map(|(n, b)| (&n[..], b.clone())).collect();
    let path = dir.file("sparse.xlsx", &archive(&parts));
    let (status, _, err) = run(&path, "DESCRIPTIVES /VARIABLES=x.\n", &[]);
    assert_eq!(status, Some(1), "{err}");
}
