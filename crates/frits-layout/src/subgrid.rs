//! §Grid §9 — the subgrid's share of its parent grid, answered in the flow
//! walk, where the parent is in scope.
//!
//! A subgrid adopts the spanned portion of its parent grid in each axis it
//! wears the keyword in: its tracks are the parent's tracks over the span
//! (§9 — "its track sizes are governed by the parent grid"), its lines wear
//! the names the parent's lines wear beside the ones it writes locally, and
//! its gutters are the parent's where it wrote `normal`. The delegate knows
//! nothing of any of it — taffy sizes each grid on its own, and a subgrid is
//! an ordinary item as far as it is concerned — so the adopting is answered
//! here, before the subgrid's own box is laid out: [`resolve`] reads the
//! parent's style and the item's, counts the span out of the placement, and
//! hands the flow walk the tracks and names the subgrid's style then wears.
//!
//! The span counts out exactly where §9 pins it. A fixed span is the sheet's
//! own number; a share inside the parent's list travels as the share it is,
//! because a subgrid's free space is the spanned tracks' own and the fractions
//! divide the same over both; a name is counted through the parent's lines
//! wearing it, the `<name>-start`/`<name>-end` lines the areas wear (§7.3.2)
//! among them, and §8.3.1's conflict rules settle the two edges into an
//! order. The names are merged per §9's own example: an area that overlaps the
//! span lends its `<name>-start`/`<name>-end` to the subgrid's lines those
//! edges stand on, an edge that falls outside the span lending to the first or
//! last line instead, "such that a named grid area exists" within the subgrid;
//! an area the subgrid does not overlap at all lends nothing.
//!
//! What the section asks beyond that keeps its waiting, and each boundary is
//! written down where it lands: the gutters a subgrid writes that differ from
//! the parent's are worn as written rather than center-aligned by §9's
//! difference-as-margin arithmetic; a subgrid whose axis is auto-placed — or
//! whose parent counts its tracks when the grid sizes them — keeps the
//! initial value §7.2 gives a grid with no parent to answer to; §9's
//! no-implicit-track clamping of the subgrid's own items is the delegate's
//! implicit tracks rather than the clamping; the names an area wears are
//! inherited one level deep, from the grid that declared them; and the
//! subgrid's content sizes the parent's tracks as the one item it is, not as
//! the §9 hypothetical items the section's track sizing reads.

use frits_core::style::{ComputedStyle, GridLine, GridTemplate, GridTrack, ResolveCtx};

/// One axis's adopted share: the parent's tracks over the span, and the names
/// the subgrid's lines wear — one set per line, the subgrid's own
/// `<line-name-list>` merged into the set the parent's line wore.
#[derive(Clone, Debug)]
pub(crate) struct Axis {
    /// The parent's tracks, term for term, over the spanned lines.
    pub tracks: Vec<GridTrack>,
    /// One name set per subgrid line — the span plus one of them, the trailing
    /// one the line after the last track, as a named template's are.
    pub names: Vec<Vec<String>>,
    /// The parent grid's resolution context. Adopted percentages belong to the
    /// parent's resulting axis size, not to the subgrid's own box.
    pub ctx: ResolveCtx,
}

/// What one item's subgrid resolves to: each axis the parent could answer for,
/// and the gutters the subgrid wears — its own where it wrote them, the
/// parent's where it wrote `normal` (§9), and `None` on an axis that is not
/// subgridded, whose gutters are the subgrid's own declared ones.
#[derive(Clone, Debug)]
pub(crate) struct Resolved {
    /// The columns the subgrid adopts, where it wears the keyword in them and
    /// the parent could answer for them.
    pub columns: Option<Axis>,
    /// The rows, and the same reading — §3.4 admits a subgrid in either axis
    /// or in both, and each axis answers for itself.
    pub rows: Option<Axis>,
    /// (row gap, column gap), the subgridded axes' `normal`s answered for.
    pub gap: (Option<f32>, Option<f32>),
}

/// Answer one item's subgrid axes against the parent grid it stands in, or
/// `None` where neither axis can be answered — the keyword then travels
/// unanswered, and §7.2's own answer for a grid with no parent to answer to
/// gives it the initial value: `none`, and a standalone grid.
pub(crate) fn resolve(
    parent: &ComputedStyle,
    parent_resolved: Option<&Resolved>,
    item: &ComputedStyle,
    parent_ctx: ResolveCtx,
) -> Option<Resolved> {
    let col_local = match &item.grid_template_columns {
        GridTemplate::Subgrid(local) => Some(local.as_slice()),
        _ => None,
    };
    let row_local = match &item.grid_template_rows {
        GridTemplate::Subgrid(local) => Some(local.as_slice()),
        _ => None,
    };
    if col_local.is_none() && row_local.is_none() {
        return None;
    }
    // The gutters a `normal` answers to: the parent's own answer where the
    // parent is a subgrid answered for above, its declared ones where it
    // stands alone, and the zero an ordinary grid's `normal` has always meant.
    let parent_gap = match parent_resolved {
        Some(r) => (r.gap.0.unwrap_or(0.0), r.gap.1.unwrap_or(0.0)),
        None => (parent.gap.0.unwrap_or(0.0), parent.gap.1.unwrap_or(0.0)),
    };
    let columns = col_local.and_then(|local| {
        axis(
            parent,
            parent_resolved,
            true,
            local,
            &item.grid_column_start,
            &item.grid_column_end,
            parent_ctx,
        )
    });
    let rows = row_local.and_then(|local| {
        axis(
            parent,
            parent_resolved,
            false,
            local,
            &item.grid_row_start,
            &item.grid_row_end,
            parent_ctx,
        )
    });
    if columns.is_none() && rows.is_none() {
        return None;
    }
    let gap = (
        rows.is_some().then(|| item.gap.0.unwrap_or(parent_gap.0)),
        columns
            .is_some()
            .then(|| item.gap.1.unwrap_or(parent_gap.1)),
    );
    Some(Resolved { columns, rows, gap })
}

/// One axis's adoption: the span the item's placement counts out in the
/// parent's explicit grid, the parent's tracks over it, and the names merged
/// into the subgrid's lines. `None` is the axis keeping its waiting — the
/// placement leaves its start line to auto-placement, the parent has no
/// explicit tracks to span, or the edges leave nothing to span once §9's
/// clamping has had its say.
fn axis(
    parent: &ComputedStyle,
    parent_resolved: Option<&Resolved>,
    columns: bool,
    local: &[Vec<String>],
    start: &GridLine,
    end: &GridLine,
    parent_ctx: ResolveCtx,
) -> Option<Axis> {
    let (tracks, names, ctx) = parent_axis(parent, parent_resolved, columns, parent_ctx)?;
    let n = tracks.len();
    if n == 0 {
        // No explicit tracks to span — the parent's axis is `none`, or a grid
        // left to its implicit ones, whose count the grid settles at layout.
        return None;
    }
    // The name table the item's placement is resolved against: the parent's
    // own line names, and the `<name>-start`/`<name>-end` lines the areas wear
    // (§7.3.2), each on the line it stands on — §3.1's numbering from one.
    let mut table: Vec<Vec<String>> = vec![Vec::new(); n + 1];
    for (line, set) in names.iter().enumerate().take(n + 1) {
        table[line] = set.clone();
    }
    if let Some(areas) = &parent.grid_template_areas {
        for area in &areas.areas {
            let (s, e) = if columns {
                (area.column_start, area.column_end)
            } else {
                (area.row_start, area.row_end)
            };
            if let Some(set) = table.get_mut(s.wrapping_sub(1) as usize) {
                set.push(format!("{}-start", area.name));
            }
            if let Some(set) = table.get_mut(e.wrapping_sub(1) as usize) {
                set.push(format!("{}-end", area.name));
            }
        }
    }
    // The start line: a number or a line's name. `auto` and the spans leave
    // the start to the auto-placement algorithm, which no declaration here can
    // answer for — a subgrid auto-placed keeps its waiting.
    let to_line = |k: i32| if k > 0 { k } else { n as i32 + 1 + k };
    let mut s = to_line(edge_line(&table, start)?);
    // The end line: a number or a name of its own, or counted from the start —
    // a span covers whole tracks, and `auto` the one track §8.3's default
    // span gives, a named span the nth line wearing the name forward of it.
    let mut e = match end {
        GridLine::Span(k) => s + *k as i32,
        GridLine::Auto => s + 1,
        GridLine::Named(name, idx) => to_line(named_line(&table, name, *idx)?),
        GridLine::NamedSpan(name, k) => to_line(nth_named_after(&table, name, s, *k)?),
        _ => to_line(edge_line(&table, end)?),
    };
    // §8.3.1: the two lines are settled into an order — the further end-ward
    // one becomes the end, and two that stand on the same one leave the span
    // of one track.
    if s > e {
        core::mem::swap(&mut s, &mut e);
    } else if s == e {
        e = s + 1;
    }
    // §9's note: the placement is clamped to the parent's explicit grid — the
    // subgrid has no implicit tracks of its own to reach into, and a start
    // line on the last one leaves nothing to span.
    let hi = n as i32 + 1;
    s = s.clamp(1, hi);
    if s >= hi {
        return None;
    }
    let e = e.clamp(s + 1, hi);
    let start_idx = (s - 1) as usize;
    let span = (e - s) as usize;
    // One set per subgrid line, merged as §9's example reads: the parent's
    // set for the line the subgrid's stands on; the area names whose overlap
    // with the span holds a track, on the lines those edges stand on, an edge
    // outside the span lending to the nearer end "such that a named grid area
    // exists"; and the subgrid's own set for the line, the excess of the list
    // ignored — §7.2's used-value rule, the span having decided it here.
    let mut out: Vec<Vec<String>> = Vec::with_capacity(span + 1);
    for j in 0..=span {
        let mut set = names.get(start_idx + j).cloned().unwrap_or_default();
        if let Some(areas) = &parent.grid_template_areas {
            for area in &areas.areas {
                let (a_s, a_e) = if columns {
                    (area.column_start as i32, area.column_end as i32)
                } else {
                    (area.row_start as i32, area.row_end as i32)
                };
                let (os, oe) = (a_s.max(s), a_e.min(e));
                if os < oe {
                    // The edge lends its name to the line it stands on — the
                    // span's first or last where the edge falls outside it.
                    if os == a_s && j == (os - s) as usize {
                        set.push(format!("{}-start", area.name));
                    }
                    if oe == a_e && j == (oe - s) as usize {
                        set.push(format!("{}-end", area.name));
                    }
                }
            }
        }
        if let Some(own) = local.get(j) {
            set.extend(own.iter().cloned());
        }
        out.push(set);
    }
    Some(Axis {
        tracks: tracks[start_idx..start_idx + span].to_vec(),
        names: out,
        ctx,
    })
}

type ParentAxis<'a> = (&'a [GridTrack], &'a [Vec<String>], ResolveCtx);

/// The parent's tracks and names for one axis: the ones a resolved subgrid
/// parent adopted — a subgrid of a subgrid spans the tracks its parent took,
/// not the sheet's — or the sheet's own list where the parent stands alone.
/// `None` is a parent with nothing to hand on: an axis wearing the keyword
/// unanswered, or a list whose fill repetitions count their tracks when the
/// grid sizes them (§7.2.3.2), a count no declaration here can read.
fn parent_axis<'a>(
    parent: &'a ComputedStyle,
    parent_resolved: Option<&'a Resolved>,
    columns: bool,
    parent_ctx: ResolveCtx,
) -> Option<ParentAxis<'a>> {
    if let Some(r) = parent_resolved {
        let axis = if columns {
            r.columns.as_ref()?
        } else {
            r.rows.as_ref()?
        };
        return Some((axis.tracks.as_slice(), axis.names.as_slice(), axis.ctx));
    }
    let template = if columns {
        &parent.grid_template_columns
    } else {
        &parent.grid_template_rows
    };
    match template {
        GridTemplate::Standalone(list) => {
            if list
                .iter()
                .any(|t| matches!(t, GridTrack::AutoRepeat { .. }))
            {
                return None;
            }
            let names = if columns {
                parent.grid_template_column_names.as_slice()
            } else {
                parent.grid_template_row_names.as_slice()
            };
            Some((list.as_slice(), names, parent_ctx))
        }
        GridTemplate::Subgrid(_) => None,
    }
}

/// The line a `<grid-line>` that names one stands on, §3.1's numbering from
/// one — or `None` for the shapes that contribute no line: `auto` and the
/// spans. A negative number is the count from the end the caller turns.
fn edge_line(table: &[Vec<String>], line: &GridLine) -> Option<i32> {
    match line {
        // `0` is no line — the parser refuses it — and so is a name with no
        // line wearing it.
        GridLine::Line(k) if *k != 0 => Some(*k as i32),
        GridLine::Named(name, idx) => named_line(table, name, *idx),
        _ => None,
    }
}

/// The nth line wearing a name, §8.3 counting the lines that wear it: a lone
/// name the first, a name beside a positive integer the nth of them from the
/// start, a negative one counting back from the end. §8.3's assumption that
/// the implicit lines wear a name none was found for keeps its waiting here —
/// the explicit lines are the parent's to count, and the answer stops there.
fn named_line(table: &[Vec<String>], name: &str, idx: i16) -> Option<i32> {
    let hits: Vec<i32> = table
        .iter()
        .enumerate()
        .filter(|(_, set)| set.iter().any(|n| n == name))
        .map(|(i, _)| i as i32 + 1)
        .collect();
    match idx.cmp(&0) {
        core::cmp::Ordering::Equal => hits.first().copied(),
        core::cmp::Ordering::Greater => hits.get(idx as usize - 1).copied(),
        core::cmp::Ordering::Less => hits
            .get(hits.len().checked_sub(idx.unsigned_abs() as usize)?)
            .copied(),
    }
}

/// The kth line wearing a name forward of a line that stands on one — §8.3's
/// span counted by name, as `grid-column-end: span C` reads: the nth line
/// wearing `C` from the start edge the placement stands on.
fn nth_named_after(table: &[Vec<String>], name: &str, after: i32, k: u16) -> Option<i32> {
    table
        .iter()
        .enumerate()
        .filter(|(i, set)| *i as i32 + 1 > after && set.iter().any(|n| n == name))
        .map(|(i, _)| i as i32 + 1)
        .nth(k as usize - 1)
}
