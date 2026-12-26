//! A diagram taken out of the app: as a drawing (SVG) any browser or
//! document shows, or as Mermaid's text, which stays with the code.

use std::fmt::Write as _;

use super::entity::{Diagram, FOOT, HEAD, Lists, ROW, WIDTH};
use super::{Line, Spot};

/// The room around the drawing, and in a card.
const AROUND: f32 = 32.;
const INSIDE: f32 = 12.;
/// A letter's width in the code face, a hundredth of its size.
const LETTER: f32 = 0.6;

/// The colours of a drawing, as `0xRRGGBB`.
#[derive(Debug, Clone, Copy)]
pub struct Inks {
    pub paper: u32,
    pub card: u32,
    pub edge: u32,
    pub ink: u32,
    pub muted: u32,
    pub line: u32,
}

impl Diagram {
    /// The diagram with its cards on `spots`, as an SVG document.
    #[must_use]
    pub fn svg(&self, spots: &[Spot], lists: Lists, inks: &Inks) -> String {
        let (right, low) = self.extent(spots, lists);
        let (width, height) = (right + 2. * AROUND, low + 2. * AROUND);
        let mut out = String::with_capacity(1_024 * (self.entities.len() + 1));
        out.push_str("<svg xmlns=\"http://www.w3.org/2000/svg\"");
        // Writing to a String never fails.
        write!(
            out,
            " width=\"{width:.0}\" height=\"{height:.0}\" \
             viewBox=\"{:.0} {:.0} {width:.0} {height:.0}\" \
             font-family=\"'JetBrains Mono NL','JetBrains Mono',Menlo,Consolas,monospace\">\n\
             <rect x=\"{:.0}\" y=\"{:.0}\" width=\"100%\" height=\"100%\" fill=\"#{:06x}\"/>\n",
            -AROUND, -AROUND, -AROUND, -AROUND, inks.paper
        )
        .ok();
        for key in &self.keys {
            if let Some(line) = self.line(key, spots, lists) {
                draw_line(&mut out, &line, key.declared, inks.line);
            }
        }
        for at in 0..self.entities.len() {
            self.draw_card(&mut out, at, spots, lists, inks);
        }
        out.push_str("</svg>\n");
        out
    }

    fn draw_card(
        &self,
        out: &mut String,
        at: usize,
        spots: &[Spot],
        lists: Lists,
        inks: &Inks,
    ) -> Option<()> {
        let entity = self.entities.get(at)?;
        let card = self.card(at, spots, lists)?;
        let (x, y) = (card.at.x, card.at.y);
        writeln!(
            out,
            "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{WIDTH}\" height=\"{:.1}\" rx=\"6\" \
             fill=\"#{:06x}\" stroke=\"#{:06x}\"/>",
            card.height, inks.card, inks.edge
        )
        .ok()?;
        let (left, end) = (x + INSIDE, x + WIDTH - INSIDE);
        let mut text = |(x, middle): (f32, f32), size: f32, how: &str, ink: u32, words: &str| {
            writeln!(
                out,
                "<text x=\"{x:.1}\" y=\"{:.1}\" font-size=\"{size}\"{how} \
                 fill=\"#{ink:06x}\">{}</text>",
                middle + size * 0.35,
                escaped(words)
            )
            .ok()
        };
        let room = WIDTH - 2. * INSIDE;
        text(
            (left, y + HEAD / 2.),
            12.,
            " font-weight=\"600\"",
            inks.ink,
            &fitted(&entity.called, room, 12.),
        )?;
        let mut middle = y + HEAD + ROW / 2.;
        for (_, field) in entity.listed(lists) {
            // The name first: the type has what it leaves.
            let name = fitted(&field.name, room, 11.);
            let taken = letters(&name) * 11. * LETTER + INSIDE;
            let type_name = fitted(&field.type_name, room - taken, 11.);
            text((left, middle), 11., "", inks.ink, &name)?;
            text(
                (end, middle),
                11.,
                " text-anchor=\"end\"",
                inks.muted,
                &type_name,
            )?;
            middle += ROW;
        }
        let rest = entity.left_out(lists);
        if rest > 0 {
            let s = if rest == 1 { "" } else { "s" };
            let words = format!("{rest} more column{s}");
            let middle = y + card.height - FOOT / 2.;
            text((left, middle), 11., "", inks.muted, &words)?;
        }
        Some(())
    }

    /// The same as Mermaid's `erDiagram`. It has no words for a key that
    /// is only said, so its line is a dotted one.
    #[must_use]
    pub fn mermaid(&self, lists: Lists) -> String {
        let mut out = String::from("erDiagram\n");
        for entity in &self.entities {
            let name = quoted(&entity.called);
            if entity.listed(lists).next().is_none() {
                writeln!(out, "    {name}").ok();
                continue;
            }
            writeln!(out, "    {name} {{").ok();
            for (_, field) in entity.listed(lists) {
                let key = if field.holds { " FK" } else { "" };
                let (type_name, field) = (word(&field.type_name), word(&field.name));
                writeln!(out, "        {type_name} {field}{key}").ok();
            }
            out.push_str("    }\n");
        }
        for key in &self.keys {
            let ends = (self.entities.get(key.from), self.entities.get(key.to));
            let (Some(from), Some(to)) = ends else {
                continue;
            };
            let line = if key.declared { "}o--||" } else { "}o..||" };
            let (from, to) = (quoted(&from.called), quoted(&to.called));
            writeln!(out, "    {from} {line} {to} : {}", quoted(&key.said)).ok();
        }
        out
    }
}

fn draw_line(out: &mut String, line: &Line, declared: bool, ink: u32) {
    let dashes = if declared {
        ""
    } else {
        " stroke-dasharray=\"5 4\""
    };
    let Line {
        from,
        from_bend,
        to_bend,
        to,
    } = line;
    // Its head points the way it arrives.
    let back = if to_bend.x < to.x { -7. } else { 7. };
    writeln!(
        out,
        "<path d=\"M{:.1} {:.1} C{:.1} {:.1} {:.1} {:.1} {:.1} {:.1}\" fill=\"none\" \
         stroke=\"#{ink:06x}\" stroke-width=\"1.4\"{dashes}/>\n\
         <path d=\"M{:.1} {:.1} l{back} -3.5 v7 z\" fill=\"#{ink:06x}\"/>",
        from.x,
        from.y,
        from_bend.x,
        from_bend.y,
        to_bend.x,
        to_bend.y,
        to.x + back,
        to.y,
        to.x,
        to.y,
    )
    .ok();
}

fn letters(words: &str) -> f32 {
    words.chars().fold(0., |count, _| count + 1.)
}

/// As much of `words` as `room` holds, an ellipsis for the rest.
fn fitted(words: &str, room: f32, size: f32) -> String {
    let each = size * LETTER;
    if letters(words) * each <= room {
        return words.to_owned();
    }
    let mut taken = 2. * each;
    let mut cut: String = words
        .chars()
        .take_while(|_| {
            let fits = taken <= room;
            taken += each;
            fits
        })
        .collect();
    if !cut.is_empty() {
        cut.push('…');
    }
    cut
}

fn escaped(words: &str) -> String {
    words
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A name in Mermaid's quotes, which have no way to hold one.
fn quoted(words: &str) -> String {
    format!("\"{}\"", words.replace(['"', '\n'], "'"))
}

/// A type or a column as Mermaid takes one: letters, figures and `_`, a
/// letter first.
fn word(words: &str) -> String {
    let plain: String = words
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let plain = plain.trim_end_matches('_');
    match plain.chars().next() {
        Some(first) if first.is_alphabetic() => plain.to_owned(),
        Some(_) => format!("c{plain}"),
        None => "unknown".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::entity::{Entity, Field, Key};
    use super::*;

    fn shop() -> Diagram {
        let field = |name: &str, type_name: &str, holds, pointed| Field {
            name: name.into(),
            type_name: type_name.into(),
            holds,
            pointed,
        };
        let entity = |called: &str, fields| Entity {
            called: called.into(),
            fields,
            ..Entity::default()
        };
        Diagram {
            entities: vec![
                entity(
                    "orders",
                    vec![
                        field("id", "bigint", false, false),
                        field("customer id", "numeric(10,2)", true, false),
                    ],
                ),
                entity("crm.<people>", vec![field("id", "bigint", false, true)]),
            ],
            keys: vec![Key {
                from: 0,
                to: 1,
                column: Some(1),
                target: Some(0),
                said: "customer id".into(),
                declared: true,
            }],
        }
    }

    #[test]
    fn mermaid_reads_every_name() {
        assert_eq!(
            shop().mermaid(Lists::All),
            "erDiagram\n    \"orders\" {\n        bigint id\n        numeric_10_2 customer_id \
             FK\n    }\n    \"crm.<people>\" {\n        bigint id\n    }\n    \"orders\" }o--|| \
             \"crm.<people>\" : \"customer id\"\n"
        );
        assert_eq!(word("2fa"), "c2fa");
        assert_eq!(word("[]"), "unknown");
    }

    #[test]
    fn the_drawing_holds_every_card_and_line_with_its_names_escaped() {
        let shop = shop();
        let spots = shop.place(Lists::Keys, 900.).spots;
        let inks = Inks {
            paper: 0xff_ffff,
            card: 0xfa_fafa,
            edge: 0xdd_dddd,
            ink: 0x11_1111,
            muted: 0x77_7777,
            line: 0x99_9999,
        };
        let svg = shop.svg(&spots, Lists::Keys, &inks);
        assert!(svg.contains(">crm.&lt;people&gt;</text>"), "{svg}");
        assert!(svg.contains(">1 more column</text>"), "{svg}");
        assert_eq!(svg.matches("stroke-width").count(), 1);
        assert_eq!(svg.matches("<text").count(), 7);
        assert!(svg.trim_end().ends_with("</svg>"));
    }

    #[test]
    fn a_name_too_long_for_its_card_is_cut() {
        assert_eq!(fitted("orders", 100., 11.), "orders");
        let cut = fitted("a_very_long_column_name_indeed", 100., 11.);
        assert!(
            cut.ends_with('…') && letters(&cut) * 11. * LETTER <= 100.,
            "{cut}"
        );
        assert_eq!(fitted("bigint", 3., 11.), "");
    }
}
