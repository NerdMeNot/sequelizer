//! Slate light and Slate dark, from the design's F2 board ("Slate light &
//! dark, contrast"). Light is the default; dark uses the same steps inverted,
//! so switching moves nothing. Values are `0xRRGGBB`.

pub mod size;
pub mod ty;

use sequelizer_engine::Environment;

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
    /// The rail's icons are carved in: a hairline of shadow along their top
    /// edges and of light along their bottom ones, lit from above.
    /// The groove's floor: the icon itself, a step quieter than `muted`.
    pub carve_ink: u32,
    pub carve_shadow: u32,
    pub carve_light: u32,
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
    /// Stop buttons and failures.
    pub danger: u32,
    /// A connection that is open.
    pub ok: u32,
    /// Something worth knowing that blocks nothing: a test step's note.
    pub warning: u32,
    /// A cell with a new value not committed yet, and a row to be deleted.
    pub pending: u32,
    pub removed: u32,
    /// Each environment's colour: the title bar strip, the active tab's
    /// edge, the sidebar's edge and the status bar dot.
    pub production: u32,
    pub staging: u32,
    pub development: u32,
    pub local: u32,
    pub code: Code,
    pub kinds: Kinds,
    /// A chart's series, in order: the same on both themes, from the
    /// Overview and Profile boards.
    pub chart: [u32; 5],
}

impl Palette {
    /// The colour that marks `environment` everywhere it shows.
    pub const fn environment(&self, environment: Environment) -> u32 {
        match environment {
            Environment::Production => self.production,
            Environment::Staging => self.staging,
            Environment::Development => self.development,
            Environment::Local => self.local,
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

/// Chart series, the boards' blue, green, orange, amber and pink.
const CHART: [u32; 5] = [
    0x0033_8CED,
    0x0000_A888,
    0x00E7_6624,
    0x00D2_8E05,
    0x00E2_4D8B,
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
    title_bar: 0x00E4_E8EE,
    title_text: 0x001D_232B,
    muted: 0x005D_6773,
    tree: 0x00EE_F1F5,
    tree_text: 0x001D_232B,
    selection: 0x002F_6FDB,
    tabs: 0x00E8_ECF1,
    work: 0x00FF_FFFF,
    stripe: 0x00F2_F4F7,
    work_text: 0x001D_232B,
    border: 0x00D3_D9E1,
    input: 0x00F4_F6F9,
    dock: 0x00EE_F4FD,
    dock_text: 0x0026_303D,
    chip: 0x00DC_E8FA,
    chip_text: 0x001D_4FA8,
    status: 0x00E4_E8EE,
    status_text: 0x004F_5863,
    rail: 0x00E4_E8EE,
    rail_hover: 0x00D8_DDE5,
    carve_ink: 0x0073_7D8B,
    carve_shadow: 0x0030_3742,
    carve_light: 0x00FF_FFFF,
    hover: 0x00F4_F6F9,
    hover_side: 0x00E4_E8EE,
    line: 0x00E3_E7ED,
    strong: 0x00C5_CDD7,
    focus: 0x2F6F_DB59,
    shadow: 0x141E_2D2E,
    tip: 0x001D_232B,
    tip_text: 0x00F4_F6F9,
    accent: 0x002F_6FDB,
    on_accent: 0x00FF_FFFF,
    danger: 0x00C8_412B,
    ok: 0x002E_9A5B,
    warning: 0x00A0_5F0C,
    pending: 0x00FD_F1D6,
    removed: 0x00FB_E6E2,
    production: 0x00D2_553F,
    staging: 0x00C9_8A1E,
    development: 0x002F_6FDB,
    local: 0x007A_8490,
    kinds: KINDS,
    chart: CHART,
    code: Code {
        text: 0x001D_232B,
        keyword: 0x007B_61C9,
        type_name: 0x0016_529A,
        function: 0x001D_4FA8,
        string: 0x001F_7A45,
        number: 0x00C0_7A2C,
        comment: 0x007A_8490,
        operator: 0x005D_6773,
        parameter: 0x00A3_5F00,
        error: 0x00B2_3A26,
        gutter: 0x009A_A3AE,
        gutter_current: 0x003A_424D,
        current_line: 0x00F7_F8FA,
        cursor: 0x002F_6FDB,
        selection: 0x2F6F_DB33,
        menu: 0x00FF_FFFF,
        menu_selected: 0x00DC_E8FA,
        menu_detail: 0x005D_6773,
    },
};

pub const SLATE_DARK: Palette = Palette {
    title_bar: 0x0017_1C27,
    title_text: 0x00E6_E9F0,
    muted: 0x00A5_AEC0,
    tree: 0x001C_2230,
    tree_text: 0x00C9_D0DD,
    selection: 0x003D_5A8F,
    tabs: 0x0021_2838,
    work: 0x002C_3446,
    stripe: 0x0032_3B4E,
    work_text: 0x00E6_E9F0,
    border: 0x003A_4459,
    input: 0x0025_2C3B,
    dock: 0x001C_2B30,
    dock_text: 0x00D3_E2E4,
    chip: 0x0020_393F,
    chip_text: 0x008F_D3D9,
    status: 0x0017_1C27,
    status_text: 0x00A5_AEC0,
    rail: 0x0017_1C27,
    rail_hover: 0x0022_2938,
    carve_ink: 0x0083_8DA0,
    carve_shadow: 0x0000_0000,
    carve_light: 0x0039_4254,
    hover: 0x0031_3A4D,
    hover_side: 0x0025_2C3B,
    line: 0x0034_3E52,
    strong: 0x004A_5570,
    focus: 0x5B93_F566,
    shadow: 0x0000_0066,
    tip: 0x00E6_E9F0,
    tip_text: 0x001C_2230,
    accent: 0x005B_93F5,
    on_accent: 0x0017_1C27,
    danger: 0x00F2_836F,
    ok: 0x005C_C48A,
    warning: 0x00E8_A94B,
    pending: 0x004A_3F22,
    removed: 0x0050_2E2C,
    production: 0x00E0_604A,
    staging: 0x00E8_A94B,
    development: 0x005B_93F5,
    local: 0x008D_97AA,
    kinds: KINDS,
    chart: CHART,
    code: Code {
        text: 0x00E6_E9F0,
        keyword: 0x00B8_A6F0,
        type_name: 0x009D_C8F7,
        function: 0x00A9_C9FF,
        string: 0x009F_D8A8,
        number: 0x00E8_A94B,
        comment: 0x008D_97AA,
        operator: 0x00A5_AEC0,
        parameter: 0x00E8_C98B,
        error: 0x00F7_A898,
        gutter: 0x007E_889B,
        gutter_current: 0x00C9_D0DD,
        current_line: 0x0031_3A4D,
        cursor: 0x008D_B6FF,
        selection: 0x5B93_F555,
        menu: 0x0025_2C3B,
        menu_selected: 0x003D_5A8F,
        menu_detail: 0x00A5_AEC0,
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
