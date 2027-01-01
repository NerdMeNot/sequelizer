//! An answer's rows from a while ago: kept with its conversation, so its
//! chart is there when the conversation is opened again, and drawn so that
//! their age shows. An hour or more is said quietly, a day or more in the
//! warning's ink with the drawing paler, and a week or more on the
//! warning's ground with Refresh in words. It all stands in the card's
//! head, which keeps its height, so nothing moves once they are read again.

use std::rc::Rc;
use std::time::SystemTime;

use gpui::{
    Div, ParentElement as _, SharedString, Styled as _, WeakEntity, div, prelude::*, px, rgb,
};
use sequelizer_sql::Dialect;
use sequelizer_sql::behind::Behind;
use sequelizer_store::ThreadRows;

use super::Assistant;
use super::ask::view::unix;
use super::ask::{Asking, Before, Phase, Ran};
use crate::assets::Icon;
use crate::charts::Listed;
use crate::motion::Refresh;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, RADIUS, S1, S2, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, icon, tip};
use crate::units;

const HOUR: u64 = 3_600;
const DAY: u64 = 24 * HOUR;

/// How old an answer's rows are, as far as it changes how they are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Age {
    /// Read within the hour: nothing is said.
    Fresh,
    /// Within the day.
    Hours,
    /// Within the week.
    Days,
    Old,
}

impl Age {
    const fn of(seconds: u64) -> Self {
        match seconds {
            0..HOUR => Self::Fresh,
            HOUR..DAY => Self::Hours,
            _ if seconds < 7 * DAY => Self::Days,
            _ => Self::Old,
        }
    }

    /// How strongly the rows are drawn.
    pub(super) const fn strength(self) -> f32 {
        match self {
            Self::Fresh | Self::Hours => 1.,
            Self::Days => 0.8,
            Self::Old => 0.55,
        }
    }
}

impl Asking {
    /// How old its rows are at `now`; fresh where none were read.
    pub(super) fn age(&self, now: SystemTime) -> Age {
        self.read_at
            .map_or(Age::Fresh, |at| Age::of(unix(now).saturating_sub(unix(at))))
    }

    /// Its rows as the store keeps them.
    pub(super) fn kept_rows(&self) -> Option<ThreadRows> {
        let ran = self.ran.as_ref()?;
        let listed = &ran.listed;
        let before = ran.before.as_ref().map(Before::packed);
        let mut rows = ThreadRows::pack(&listed.columns, &listed.rows, &ran.withheld)?
            .with_before(&before.unwrap_or_default());
        rows.more = ran.more;
        rows.by_you = ran.by_you;
        rows.ms = ran.ms;
        rows.moved_on = self.moved_on;
        Some(rows)
    }
}

impl Ran {
    /// Rows kept with their conversation, which `sql` read. None of them
    /// goes to a model.
    pub(super) fn from_kept(kept: &ThreadRows, sql: &str, dialect: Dialect) -> Self {
        let made = Behind::of(dialect, sql).map(|behind| behind.made());
        let listed = Listed::new(kept.columns(), kept.rows()).made(made, kept.more);
        Self {
            more: kept.more,
            by_you: kept.by_you,
            withheld: kept.withheld().into(),
            before: Before::unpacked(&kept.before()),
            ..Self::of(listed, kept.ms)
        }
    }
}

impl Before {
    /// Its words and its days, then a value for each figure.
    fn packed(&self) -> Vec<Option<Box<str>>> {
        let (now, then) = self.days;
        [&self.said, &self.sql, &self.now]
            .into_iter()
            .cloned() // the store's own
            .chain([now, then].map(|days| days.to_string().into()))
            .map(Some)
            .chain(
                self.values
                    .iter()
                    .map(|value| value.map(|value| value.to_string().into())),
            )
            .collect()
    }

    fn unpacked(kept: &[Option<Box<str>>]) -> Option<Self> {
        let [
            Some(said),
            Some(sql),
            Some(now),
            Some(days),
            Some(then),
            values @ ..,
        ] = kept
        else {
            return None;
        };
        Some(Self {
            said: said.clone(), // the answer's own, of the few words there are
            sql: sql.clone(),
            now: now.clone(),
            days: (days.parse().ok()?, then.parse().ok()?),
            values: values
                .iter()
                .map(|value| value.as_deref()?.parse().ok())
                .collect(),
        })
    }
}

/// In the head of the card of the turn with id `turn`: how old its rows
/// are, and the way to read them again. Nothing while they are fresh.
pub(super) fn aged(
    this: &WeakEntity<Assistant>,
    (index, turn, asking): (usize, u64, &Asking),
    busy: bool,
    palette: &Palette,
) -> Option<Div> {
    let now = SystemTime::now();
    let at = asking.read_at?;
    let age = asking.age(now);
    if age == Age::Fresh {
        return None;
    }
    let busy = busy || asking.phase == Phase::Again;
    let ago: SharedString = units::ago(unix(now), unix(at)).into();
    let this = WeakEntity::clone(this);
    let again = Rc::new(move |cx: &mut gpui::App| {
        this.update(cx, |assistant, cx| assistant.read_again(Some(turn), cx))
            // The window closed meanwhile.
            .ok();
    });
    let when = format!("Read on {}", on(at));
    let said = div()
        .id(("ask-age", index))
        .debug_selector(move || format!("ask-age-{index}"))
        .flex()
        .items_center()
        .gap(px(S1))
        .small()
        .tabular()
        .tooltip(tip(when, None));
    let line = div().flex_none().flex().items_center();
    let refresh = || {
        let again = Rc::clone(&again);
        Refresh::new(format!("ask-again-{index}"), "Read it again")
            .busy(busy)
            .on_click(move |_, _, cx| again(cx))
    };
    Some(match age {
        Age::Fresh => return None,
        Age::Hours => line
            .child(said.text_color(rgb(palette.muted)).child(ago))
            .child(refresh()),
        Age::Days => line
            .child(
                said.text_color(rgb(palette.warning))
                    .child(icon(Icon::History, ICON_SMALL, palette.warning))
                    .child(ago),
            )
            .child(refresh()),
        Age::Old => {
            let press = Rc::clone(&again);
            line.gap(px(S2))
                .pl(px(S2))
                .rounded(px(RADIUS))
                .bg(rgb(palette.pending))
                .child(
                    said.gap(px(TIGHT))
                        .semibold()
                        .text_color(rgb(palette.warning))
                        .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
                        .child(ago),
                )
                .child(
                    Button::new(("ask-refresh", index), "Refresh")
                        .icon(Icon::Retry)
                        .small()
                        .disabled(busy)
                        .render(palette)
                        .debug_selector(move || format!("ask-again-{index}"))
                        .on_click(move |_, _, cx| press(cx)),
                )
        }
    })
}

/// "21 December 2026, 14:05", on this Mac's clock.
fn on(at: SystemTime) -> String {
    let zoned = jiff::Timestamp::try_from(at).map(|at| at.to_zoned(jiff::tz::TimeZone::system()));
    zoned.map_or_else(
        |_| "a day this Mac can't say".to_owned(),
        |at| at.strftime("%-d %B %Y, %H:%M").to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_look_older_the_older_they_are() {
        use Age::{Days, Fresh, Hours, Old};
        let ages = [
            0,
            HOUR - 1,
            HOUR,
            DAY - 1,
            DAY,
            7 * DAY - 1,
            7 * DAY,
            u64::MAX,
        ]
        .map(Age::of);
        assert_eq!(ages, [Fresh, Fresh, Hours, Hours, Days, Days, Old, Old]);
        assert!(ages.is_sorted_by(|a, b| a.strength() >= b.strength()));
    }

    #[test]
    fn a_card_comes_back_with_its_rows_its_chart_and_the_period_before() {
        use sequelizer_engine::chart::{Chart, Look};
        let row = |name: &str, n: Option<&str>| -> sequelizer_engine::chart::Row {
            Box::from([Some(name.into()), n.map(Into::into)])
        };
        let listed = Listed::new(
            vec!["reason".into(), "refunds".into()],
            vec![row("Damaged", Some("5")), row("Late", Some("2"))],
        );
        let before = Before {
            said: "November".into(),
            values: vec![Some(3.5), None],
            sql: "SELECT 1".into(),
            now: "December".into(),
            days: (31, 30),
        };
        let asking = Asking {
            ran: Some(Ran {
                more: true,
                by_you: true,
                withheld: ["email".into()].into(),
                before: Some(before),
                ..Ran::of(listed, 84)
            }),
            moved_on: true,
            ..Asking::new()
        };
        let kept = asking.kept_rows().unwrap();
        assert!(kept.moved_on);
        let back = Ran::from_kept(
            &kept,
            "SELECT reason, count(*) FROM r GROUP BY 1",
            Dialect::Postgres,
        );
        let was = asking.ran.unwrap();
        assert_eq!(back.listed.rows, was.listed.rows);
        assert_eq!(
            (back.ms, back.more, back.by_you, back.sent),
            (84, true, true, 0)
        );
        assert_eq!(back.withheld, was.withheld);
        let then = back.before.as_ref().unwrap();
        assert_eq!((&*then.said, then.days), ("November", (31, 30)));
        assert_eq!(then.values, [Some(3.5), None]);
        assert_eq!(back.drawn.as_ref().unwrap().chart(), Chart::Bars);
        let share = back.drawn_as(Some(&Look::of(Chart::Share)));
        assert_eq!(share.drawn.as_ref().unwrap().chart(), Chart::Share);
        // What these rows can't be drawn as leaves them as they were.
        let line = share.drawn_as(Some(&Look::of(Chart::Line)));
        assert_eq!(line.drawn.as_ref().unwrap().chart(), Chart::Share);
    }
}
