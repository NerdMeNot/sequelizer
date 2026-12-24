//! Light: pine on quiet greys, from the design's colours board. Dark:
//! the same pine, lighter, on green-greys that never reach black. Light is
//! the default; dark uses the same steps inverted, so switching moves nothing. Values are `0xRRGGBB`.

pub mod size;
pub mod ty;

use sequelizer_engine::Hue;

/// Which half of the Slate pair is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

impl Appearance {
    /// The other half of the pair.
    #[must_use]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    /// This appearance's colours. The palettes are constants, so this hands
    /// out a reference and never copies one.
    pub const fn palette(self) -> &'static Palette {
        match self {
            Self::Light => &SLATE_LIGHT,
            Self::Dark => &SLATE_DARK,
        }
    }
}

/// One theme's surfaces and inks, named by region.
#[derive(Debug, PartialEq, Eq)]
pub struct Palette {
    pub title_bar: u32,
    pub title_text: u32,
    pub muted: u32,
    pub tree: u32,
    pub tree_text: u32,
    pub selection: u32,
    pub tabs: u32,
    pub work: u32,
    /// Every other row of a result, on the work surface: a step firmer
    /// than the boards' `stripe`, which vanished on a real display.
    pub stripe: u32,
    pub work_text: u32,
    pub border: u32,
    pub input: u32,
    pub dock: u32,
    pub dock_text: u32,
    pub chip: u32,
    pub chip_text: u32,
    pub status: u32,
    pub status_text: u32,
    /// The section rail, darker than the list beside it.
    pub rail: u32,
    /// A rail item under the pointer (`hover_side` is the rail's own colour
    /// in light).
    pub rail_hover: u32,
    /// The rail's icons, a step quieter than `muted`.
    pub rail_ink: u32,
    /// Under the pointer: on the work surface, and on the side panels.
    pub hover: u32,
    pub hover_side: u32,
    /// A faint line inside a surface; `border` divides surfaces.
    pub line: u32,
    /// Fields' and secondary buttons' edges.
    pub strong: u32,
    /// The focus ring, as `0xRRGGBBAA`.
    pub focus: u32,
    /// A popover's shadow, as `0xRRGGBBAA`.
    pub shadow: u32,
    /// Tooltips: the one surface that inverts, so it never reads as content.
    pub tip: u32,
    pub tip_text: u32,
    /// The primary button (Run) and the ink on it.
    pub accent: u32,
    pub on_accent: u32,
    /// The accent's paler twin: a chart's marks beside the one that matters.
    pub bar: u32,
    /// Stop buttons and failures.
    pub danger: u32,
    /// A connection that is open.
    pub ok: u32,
    /// Something worth knowing that blocks nothing: a test step's note.
    pub warning: u32,
    /// A cell with a new value not committed yet, and a row to be deleted.
    pub pending: u32,
    pub removed: u32,
    /// A line a proposed change adds, beside `removed` for one it takes out.
    pub added: u32,
    /// The colours an environment may take: the title bar strip, the
    /// active tab's edge, the sidebar's edge and the status bar dot. Red
    /// is protected environments' alone.
    pub red: u32,
    pub amber: u32,
    pub blue: u32,
    pub purple: u32,
    pub green: u32,
    pub grey: u32,
    pub orange: u32,
    pub teal: u32,
    pub cyan: u32,
    pub indigo: u32,
    pub pink: u32,
    pub brown: u32,
    pub code: Code,
    pub kinds: Kinds,
    /// A chart's series, in order.
    pub chart: [u32; 5],
}

impl Palette {
    /// The colour that marks an environment of `hue` everywhere it shows.
    pub const fn hue(&self, hue: Hue) -> u32 {
        match hue {
            Hue::Red => self.red,
            Hue::Amber => self.amber,
            Hue::Blue => self.blue,
            Hue::Purple => self.purple,
            Hue::Green => self.green,
            Hue::Grey => self.grey,
            Hue::Orange => self.orange,
            Hue::Teal => self.teal,
            Hue::Cyan => self.cyan,
            Hue::Indigo => self.indigo,
            Hue::Pink => self.pink,
            Hue::Brown => self.brown,
        }
    }
}

/// The explorer's marks for kinds of object and scope levels: a white
/// letter on each, so they read the same on both themes.
#[derive(Debug, PartialEq, Eq)]
pub struct Kinds {
    pub table: u32,
    pub view: u32,
    pub function: u32,
    pub sequence: u32,
    pub type_: u32,
    pub foreign: u32,
    pub database: u32,
    pub schema: u32,
}

/// Chart series in light, from the colours board (pine, amber, plum, sky,
/// rust): neighbours stay apart for colour-blind people.
const CHART_LIGHT: [u32; 5] = [
    0x0000_7D66,
    0x00E0_962A,
    0x008E_4585,
    0x003F_8FCF,
    0x00C2_542F,
];

/// The same series in dark, each stepped for its surface and checked again
/// for contrast and colour-blind separation.
const CHART_DARK: [u32; 5] = [
    0x001F_A382,
    0x00C9_8A1E,
    0x00C8_609F,
    0x003F_8FDB,
    0x00DB_6340,
];

/// The same marks on both themes, from the explorer boards.
const KINDS: Kinds = Kinds {
    table: 0x002F_8F6B,
    view: 0x003E_9BB0,
    function: 0x00C0_7A2C,
    sequence: 0x007D_8592,
    type_: 0x00A3_5C9B,
    foreign: 0x005B_6472,
    database: 0x008C_6BD1,
    schema: 0x003E_7BD6,
};

/// The SQL editor's inks, from the Editor board (keywords violet, strings
/// green, numbers amber, comments grey italic) and their dark steps.
#[derive(Debug, PartialEq, Eq)]
pub struct Code {
    pub text: u32,
    pub keyword: u32,
    pub type_name: u32,
    pub function: u32,
    pub string: u32,
    pub number: u32,
    pub comment: u32,
    pub operator: u32,
    pub parameter: u32,
    pub error: u32,
    pub gutter: u32,
    pub gutter_current: u32,
    pub current_line: u32,
    pub cursor: u32,
    /// Selection fill, as `0xRRGGBBAA`.
    pub selection: u32,
    pub menu: u32,
    pub menu_selected: u32,
    pub menu_detail: u32,
}

pub const SLATE_LIGHT: Palette = Palette {
    title_bar: 0x00E5_EAE9,
    title_text: 0x001B_2526,
    muted: 0x005A_6869,
    tree: 0x00EE_F2F1,
    tree_text: 0x001B_2526,
    selection: 0x0000_7D66,
    tabs: 0x00E9_EEED,
    work: 0x00FF_FFFF,
    stripe: 0x00F2_F5F4,
    work_text: 0x001B_2526,
    border: 0x00D2_DAD9,
    input: 0x00F5_F7F7,
    dock: 0x00E8_F4F0,
    dock_text: 0x0024_3132,
    chip: 0x00D5_ECE5,
    chip_text: 0x0000_604F,
    status: 0x00E5_EAE9,
    status_text: 0x004C_5A5B,
    rail: 0x00E5_EAE9,
    rail_hover: 0x00D8_DFDE,
    rail_ink: 0x006F_7E7F,
    hover: 0x00F5_F7F7,
    hover_side: 0x00E5_EAE9,
    line: 0x00E3_E9E8,
    strong: 0x00C3_CDCC,
    focus: 0x007D_6659,
    shadow: 0x141E_2D2E,
    tip: 0x001B_2526,
    tip_text: 0x00F5_F7F7,
    accent: 0x0000_7D66,
    on_accent: 0x00FF_FFFF,
    bar: 0x00A8_D2C6,
    danger: 0x00C8_412B,
    ok: 0x002E_9A5B,
    warning: 0x00A0_5F0C,
    pending: 0x00FD_F1D6,
    removed: 0x00FB_E6E2,
    added: 0x00E2_F4E8,
    red: 0x00D2_553F,
    amber: 0x00C9_8A1E,
    blue: 0x002F_6FDB,
    purple: 0x0076_57D3,
    green: 0x002E_9A5B,
    grey: 0x007A_8490,
    orange: 0x00D9_722B,
    teal: 0x001F_9A8E,
    cyan: 0x001E_95C2,
    indigo: 0x004F_5BD5,
    pink: 0x00D4_528F,
    brown: 0x009A_6B45,
    kinds: KINDS,
    chart: CHART_LIGHT,
    code: Code {
        text: 0x001B_2526,
        keyword: 0x007B_61C9,
        type_name: 0x0016_529A,
        function: 0x0000_604F,
        string: 0x001F_7A45,
        number: 0x00C0_7A2C,
        comment: 0x007A_8490,
        operator: 0x005A_6869,
        parameter: 0x00A3_5F00,
        error: 0x00B2_3A26,
        gutter: 0x0097_A4A4,
        gutter_current: 0x0036_4344,
        current_line: 0x00F8_FAF9,
        cursor: 0x0000_7D66,
        selection: 0x007D_6633,
        menu: 0x00FF_FFFF,
        menu_selected: 0x00D5_ECE5,
        menu_detail: 0x005A_6869,
    },
};

pub const SLATE_DARK: Palette = Palette {
    title_bar: 0x001A_2422,
    title_text: 0x00E6_ECEA,
    muted: 0x00A7_B7B3,
    tree: 0x001F_2A28,
    tree_text: 0x00CB_D6D3,
    selection: 0x002F_6B5C,
    tabs: 0x0024_3130,
    work: 0x002C_3A38,
    stripe: 0x0032_423F,
    work_text: 0x00E6_ECEA,
    border: 0x003B_4C49,
    input: 0x0026_322F,
    dock: 0x001D_302B,
    dock_text: 0x00D3_E4DE,
    chip: 0x0023_443B,
    chip_text: 0x008F_DCC6,
    status: 0x001A_2422,
    status_text: 0x00A7_B7B3,
    rail: 0x001A_2422,
    rail_hover: 0x0026_332F,
    rail_ink: 0x008A_9A95,
    hover: 0x0031_4140,
    hover_side: 0x0026_332F,
    line: 0x0035_4542,
    strong: 0x004C_605C,
    focus: 0x4FC2_A366,
    shadow: 0x0000_0066,
    tip: 0x00E6_ECEA,
    tip_text: 0x001F_2A28,
    accent: 0x004F_C2A3,
    on_accent: 0x0014_231F,
    bar: 0x003A_6F62,
    danger: 0x00F2_836F,
    ok: 0x005C_C48A,
    warning: 0x00E8_A94B,
    pending: 0x004A_3F22,
    removed: 0x0050_2E2C,
    added: 0x0023_4232,
    red: 0x00E0_604A,
    amber: 0x00E8_A94B,
    blue: 0x005B_93F5,
    purple: 0x009C_84F2,
    green: 0x004C_C27A,
    grey: 0x0090_A19C,
    orange: 0x00F0_894A,
    teal: 0x0045_C4B5,
    cyan: 0x004D_B8E0,
    indigo: 0x007C_87F2,
    pink: 0x00EC_78AE,
    brown: 0x00BE_8F68,
    kinds: KINDS,
    chart: CHART_DARK,
    code: Code {
        text: 0x00E6_ECEA,
        keyword: 0x00B8_A6F0,
        type_name: 0x009D_C8F7,
        function: 0x0086_D5DA,
        string: 0x00A9_D89A,
        number: 0x00E8_A94B,
        comment: 0x0090_A19C,
        operator: 0x00A7_B7B3,
        parameter: 0x00E8_C98B,
        error: 0x00F7_A898,
        gutter: 0x007F_908B,
        gutter_current: 0x00CB_D6D3,
        current_line: 0x0031_4140,
        cursor: 0x007F_E0C5,
        selection: 0x4FC2_A355,
        menu: 0x0026_322F,
        menu_selected: 0x002F_6B5C,
        menu_detail: 0x00A7_B7B3,
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_is_the_default_and_toggling_twice_returns() {
        assert_eq!(Appearance::default(), Appearance::Light);
        assert_eq!(Appearance::Light.toggled().toggled(), Appearance::Light);
    }

    #[test]
    fn no_deep_black_in_either_theme() {
        for palette in [&SLATE_LIGHT, &SLATE_DARK] {
            for surface in [
                palette.title_bar,
                palette.tree,
                palette.work,
                palette.status,
            ] {
                assert_ne!(surface, 0, "pure black surface");
            }
        }
    }
}
