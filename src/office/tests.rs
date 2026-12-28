use std::io::Write;
use std::path::PathBuf;

use super::*;

/// Собирает документ из частей.
fn pack(dir: &Path, name: &str, parts: &[(&str, &str)]) -> PathBuf {
    let p = dir.join(name);
    let mut z = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
    for (n, body) in parts {
        z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap();
    p
}

const RELS: &str = "xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn root(target: &str) -> String {
    format!("<Relationships {RELS}><Relationship Id=\"rId1\" Type=\"{R}/officeDocument\" Target=\"{target}\"/></Relationships>")
}

fn dark(p: &Page, y0: f32, y1: f32) -> usize {
    let (a, b) = ((p.h as f32 * y0) as usize * p.w * 4, (p.h as f32 * y1) as usize * p.w * 4);
    p.rgba[a..b].chunks_exact(4).filter(|c| (c[0] as u32 + c[1] as u32 + c[2] as u32) < 300).count()
}

#[test]
fn docx_pages_and_text() {
    let t = tempfile::tempdir().unwrap();
    let doc = r#"<w:document xmlns:w="w"><w:body>
        <w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:b/><w:sz w:val="40"/></w:rPr><w:t>Заголовок</w:t></w:r></w:p>
        <w:p><w:r><w:t>Первая</w:t><w:br w:type="page"/><w:t>Вторая</w:t></w:r></w:p>
        <w:tbl><w:tblPr/><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>
        <w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:body></w:document>"#;
    let f = pack(t.path(), "a.docx", &[("_rels/.rels", &root("word/document.xml")), ("word/document.xml", doc)]);
    let p = render(&f, 0, 800).unwrap();
    assert_eq!((p.h, p.pages), (800, 2));
    assert!((560..=572).contains(&p.w), "{}", p.w);
    assert!(dark(&p, 0.0, 0.2) > 100, "заголовок виден");
    assert_eq!(dark(&p, 0.5, 1.0), 0, "ниже пусто");
    assert!(dark(&render(&f, 1, 800).unwrap(), 0.0, 0.2) > 20);
    assert!(render(&f, 2, 800).is_none());
}

#[test]
fn xlsx_sheets_are_pages() {
    let t = tempfile::tempdir().unwrap();
    let wb = format!(
        r#"<workbook xmlns:r="{R}"><sheets><sheet name="Бюджет" r:id="a"/><sheet name="Скрытый" state="hidden" r:id="b"/></sheets></workbook>"#
    );
    let rels = format!(r#"<Relationships {RELS}><Relationship Id="a" Type="{R}/worksheet" Target="worksheets/s.xml"/></Relationships>"#);
    let s = r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Итого</t></is></c><c r="B1"><v>12.5</v></c></row><row r="70"><c r="A70"><v>1</v></c></row></sheetData></worksheet>"#;
    let f = pack(
        t.path(),
        "a.xlsx",
        &[
            ("_rels/.rels", &root("xl/workbook.xml")),
            ("xl/workbook.xml", &wb),
            ("xl/_rels/workbook.xml.rels", &rels),
            ("xl/worksheets/s.xml", s),
        ],
    );
    let p = render(&f, 0, 600).unwrap();
    assert_eq!(p.pages, 2, "70 строк — две страницы");
    assert_eq!(p.rgba.len(), p.w * p.h * 4);
}

#[test]
fn excel_numbers() {
    let f = xlsx::format_number;
    assert_eq!(f(1234567.891, "#,##0.00"), "1\u{a0}234\u{a0}567,89");
    assert_eq!(f(0.256, "0%"), "26%");
    assert_eq!(f(-3.5, "0.0"), "-3,5");
    assert_eq!(f(45658.0, "dd.mm.yyyy"), "01.01.2025");
    assert_eq!(f(45658.75, "dd.mm.yyyy h:mm"), "01.01.2025 18:00");
    assert_eq!(f(1500.0, "#,##0\\ \"₽\""), "1\u{a0}500 ₽");
    assert_eq!(f(0.1 + 0.2, ""), "0,3");
    assert_eq!(f(42.0, "General"), "42");
}

#[test]
fn broken_documents_are_none() {
    let t = tempfile::tempdir().unwrap();
    for (n, parts) in [
        ("a.docx", vec![("word/document.xml", "<не xml")]),
        ("b.pptx", vec![("ppt/presentation.xml", "<p/>")]),
        ("c.xlsx", vec![("xl/workbook.xml", "<w/>")]),
        ("d.docx", vec![]),
    ] {
        assert!(render(&pack(t.path(), n, &parts), 0, 300).is_none(), "{n}");
    }
    let f = t.path().join("e.docx");
    std::fs::write(&f, b"PK\x03\x04 junk").unwrap();
    assert!(render(&f, 0, 300).is_none());
    std::fs::write(&f, b"\xD0\xCF\x11\xE0 junk").unwrap();
    assert!(render(&f, 0, 300).is_none());
    // Простой текст под именем документа всё-таки показываем.
    std::fs::write(&f, "Отчёт\nо работе").unwrap();
    assert!(dark(&render(&f, 0, 600).unwrap(), 0.0, 0.3) > 20);
}

#[test]
fn rtf_text_and_table() {
    let t = tempfile::tempdir().unwrap();
    let f = t.path().join("a.doc");
    let s = r"{\rtf1\ansi\ansicpg1251{\fonttbl{\f0\fcharset204 Arial;}}{\colortbl;\red255\green0\blue0;}\paperw11906\paperh16838
\pard\qc\b\fs40 \'cf\'f0\'e8\'e2\'e5\'f2\b0\par \pard\u1084?\u1080?\u1088?\page x\par
\trowd\trleft0\cellx3000\cellx6000\intbl 1\cell 2\cell\row}";
    std::fs::write(&f, s).unwrap();
    let p = render(&f, 0, 800).unwrap();
    assert_eq!(p.pages, 2, "под именем .doc бывает RTF");
    assert!(dark(&p, 0.0, 0.3) > 100);
}
