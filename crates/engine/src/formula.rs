//! What fonts know about formulas: the distances in them, and larger forms of
//! brackets, roots and arrows (the `MATH` table of OpenType).

use crate::text::Metrics;
use ttf_parser::GlyphId;
use ttf_parser::math::{GlyphConstruction, Table};

macro_rules! sizes {
    ($($name:ident = $from:ident;)*) => {
        /// All in pixels, upwards and downwards from the baseline.
        #[derive(Clone, Copy, Debug, Default)]
        pub struct Sizes {
            $(pub $name: f32,)*
            /// Large signs are at least so high on a line of their own.
            pub large: f32,
            /// How far the degree of a root is raised, as a part of the root.
            pub raise: f32,
        }

        impl Sizes {
            /// `k`: pixels per unit.
            pub fn of(t: &Table, k: f32) -> Option<Sizes> {
                let c = t.constants?;
                Some(Sizes {
                    $($name: f32::from(c.$from().value) * k,)*
                    large: f32::from(c.display_operator_min_height()) * k,
                    raise: f32::from(c.radical_degree_bottom_raise_percent()) / 100.0,
                })
            }
        }
    };
}

sizes! {
    axis = axis_height;
    accent = accent_base_height;
    sub_shift = subscript_shift_down;
    sub_top = subscript_top_max;
    sub_drop = subscript_baseline_drop_min;
    sup_shift = superscript_shift_up;
    sup_cramped = superscript_shift_up_cramped;
    sup_bottom = superscript_bottom_min;
    sup_drop = superscript_baseline_drop_max;
    script_gap = sub_superscript_gap_min;
    sup_most = superscript_bottom_max_with_subscript;
    after_script = space_after_script;
    upper_gap = upper_limit_gap_min;
    upper_rise = upper_limit_baseline_rise_min;
    lower_gap = lower_limit_gap_min;
    lower_drop = lower_limit_baseline_drop_min;
    stack_top = stack_top_shift_up;
    stack_top_wide = stack_top_display_style_shift_up;
    stack_bottom = stack_bottom_shift_down;
    stack_bottom_wide = stack_bottom_display_style_shift_down;
    stack_gap = stack_gap_min;
    stack_gap_wide = stack_display_style_gap_min;
    stretch_top = stretch_stack_top_shift_up;
    stretch_bottom = stretch_stack_bottom_shift_down;
    stretch_above = stretch_stack_gap_above_min;
    stretch_below = stretch_stack_gap_below_min;
    top_shift = fraction_numerator_shift_up;
    top_shift_wide = fraction_numerator_display_style_shift_up;
    bottom_shift = fraction_denominator_shift_down;
    bottom_shift_wide = fraction_denominator_display_style_shift_down;
    top_gap = fraction_numerator_gap_min;
    top_gap_wide = fraction_num_display_style_gap_min;
    rule = fraction_rule_thickness;
    bottom_gap = fraction_denominator_gap_min;
    bottom_gap_wide = fraction_denom_display_style_gap_min;
    over_gap = overbar_vertical_gap;
    over_extra = overbar_extra_ascender;
    under_gap = underbar_vertical_gap;
    under_extra = underbar_extra_descender;
    root_gap = radical_vertical_gap;
    root_gap_wide = radical_display_style_vertical_gap;
    root_rule = radical_rule_thickness;
    root_extra = radical_extra_ascender;
    root_before = radical_kern_before_degree;
    root_after = radical_kern_after_degree;
}

impl Sizes {
    /// For fonts that were not made for this.
    pub fn plain(m: &Metrics, size: f32) -> Sizes {
        let (x, rule) = (m.x_height, m.underline_size);
        Sizes {
            axis: x / 2.0,
            accent: x,
            sub_shift: size * 0.225,
            sub_top: x * 0.8,
            sup_shift: size * 0.51,
            sup_cramped: size * 0.51,
            sup_drop: x / 2.0,
            sup_bottom: x / 4.0,
            script_gap: rule * 4.0,
            sup_most: x * 0.8,
            after_script: size / 5.0,
            stack_gap: rule * 3.0,
            stack_gap_wide: rule * 7.0,
            top_gap: rule,
            top_gap_wide: rule * 3.0,
            rule,
            bottom_gap: rule,
            bottom_gap_wide: rule * 3.0,
            over_gap: rule * 3.0,
            over_extra: rule,
            under_gap: rule * 3.0,
            under_extra: rule,
            root_gap: rule * 1.25,
            root_gap_wide: rule + x / 4.0,
            root_rule: rule,
            root_extra: rule,
            root_before: size * 5.0 / 18.0,
            root_after: size * -10.0 / 18.0,
            raise: 0.6,
            ..Sizes::default()
        }
    }
}

/// A larger form of a sign: some glyphs with their distance from the bottom or
/// the left end, and how long that is.
pub struct Grown {
    pub parts: Vec<(u16, f32)>,
    pub size: f32,
}

/// Nobody needs a bracket of more pieces.
const MOST: usize = 300;

/// The form of a glyph that is at least `size` long, or the longest there is.
pub fn grown(t: &Table, glyph: u16, size: f32, upright: bool, k: f32) -> Option<Grown> {
    let all = t.variants?;
    let forms = if upright { all.vertical_constructions } else { all.horizontal_constructions };
    let c: GlyphConstruction = forms.get(GlyphId(glyph))?;
    let mut last = None;
    for v in c.variants {
        let g = Grown { parts: vec![(v.variant_glyph.0, 0.0)], size: f32::from(v.advance_measurement) * k };
        if g.size >= size {
            return Some(g);
        }
        last = Some(g);
    }
    assembled(&c, f32::from(all.min_connector_overlap) * k, size, k).or(last)
}

/// Puts a sign together, repeating what can be repeated.
fn assembled(c: &GlyphConstruction, least: f32, size: f32, k: f32) -> Option<Grown> {
    let parts: Vec<_> = c.assembly.as_ref()?.parts.into_iter().take(16).collect();
    let long = |extender: bool| {
        let own = parts.iter().filter(|p| p.part_flags.extender() == extender);
        own.map(|p| f32::from(p.full_advance) * k - least).sum::<f32>()
    };
    let count = parts.iter().filter(|p| p.part_flags.extender()).count();
    let (fixed, more) = (long(false) + least, long(true));
    // Their ends may lie over each other, but not less than that.
    let times = if count > 0 && more > 0.01 { ((size - fixed) / more).ceil().max(0.0) } else { 0.0 };
    let times = (times as usize).min(MOST / count.max(1));
    let mut row: Vec<&ttf_parser::math::GlyphPart> = Vec::new();
    for p in &parts {
        let n = if p.part_flags.extender() { times } else { 1 };
        row.extend(std::iter::repeat_n(p, n));
    }
    if row.is_empty() {
        return None;
    }
    let whole = fixed + more * times as f32;
    // How much more they can lie over each other, so that it is not too long.
    let gaps = row.len() - 1;
    let most = row.windows(2).map(|w| f32::from(w[0].end_connector_length.min(w[1].start_connector_length)) * k);
    let most = most.fold(f32::INFINITY, f32::min).max(least);
    let lap = if gaps > 0 { least + ((whole - size) / gaps as f32).clamp(0.0, most - least) } else { 0.0 };
    let (mut at, mut out) = (0.0, Vec::with_capacity(row.len()));
    for p in row {
        out.push((p.glyph_id.0, at));
        at += f32::from(p.full_advance) * k - lap;
    }
    Some(Grown { parts: out, size: at + lap })
}

/// How far a slanted sign leans to the right at the top.
pub fn lean(t: &Table, glyph: u16, k: f32) -> f32 {
    let all = t.glyph_info.and_then(|i| i.italic_corrections);
    all.and_then(|l| l.get(GlyphId(glyph))).map_or(0.0, |v| f32::from(v.value) * k)
}
