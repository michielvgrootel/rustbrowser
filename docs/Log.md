# Log

One entry per commit that changed how the engine behaves, newest first. The letter in brackets is
the commit's first character — it links to the commit — and the words after the dash are that
commit's subject, so an entry can be found from `git log` as easily as from here.

This log begins with the `visibility: collapse` work; everything before it is only in `git log`.

---

## [`c`](https://github.com/michielvgrootel/rustbrowser/commit/c757327) — A hidden column gives back its width and its gap, and the grid is never told it went

The note the row work left in `part_is_collapsed` said the column half of §17.5.5 could not be done
the same way — "a collapsed `<col>` is a column the grid would have to give up, which is the
re-layout the section spends its second half arguing against". That reads the section backwards.
What the value does is "cause the entire row or column to be removed from the display, and the space
normally taken up by the row or column to be made available for other content" — removal is the
whole point of it. What the section rules out is the *other* thing: "the suppression of the row or
column, however, does not otherwise affect the layout of the table", the value existing so that
columns can go "without forcing a re-layout of the table in order to account for the potential
change in column constraints". A column is measured as though it stood and laid down as though it
were gone. That is the split the rows already work to, and it needed no new pass either.

**Layout** (`crates/orb-layout/src/flow.rs`). The column layer takes a visibility beside its width,
`ColLayer::declare` growing the two together so a column cannot be given the next one's; it is read
off the `<col>` for the same reason its width is read there — a column generates no box (§17.2) and
only the cascade has anything to say about one, which is also why the value written on a `<div>`
cannot reach this code at all. A `<colgroup>` holding no `<col>` stands for the columns of its own
`span` and answers for all of them at once; a group that holds `<col>` elements says nothing,
`visibility` being inherited and every column under it having already answered for itself. That is
also how one column can refuse: `a_column_that_asks_to_be_seen_is_seen_inside_a_collapsed_group`,
written the same way as the row that walks out of a hidden `<tbody>` in `a`.

`TableGrid::collapse_columns` is the last word, run once every column has heard what its cells, the
spans across them and the column layer had to say, and before anything reads the grid: it leaves the
column asking for nothing. One change, and everything that measures a table reads it —
`min_width`/`max_width` stop counting the column, `gap_x` parts only the columns left standing (a
table whose every column is gone takes no horizontal gap, the mirror of the row rule that a table
with no rows left takes no vertical one), and `distribute` hands it no part of what a wider table
has to spare. The ordering is the finding: zero the column before `widen_spans` and the columns its
words reached over come out narrower than those words asked for, which is exactly the re-layout the
section refuses — `a_collapsed_column_leaves_the_columns_its_words_claimed` exists to hold that and
is the only test that fails when the two lines are swapped.

Across, `run_of` takes the mask `run_space` has carried since `a`: a collapsed column lends a cell
reaching over it neither its width nor one of the gaps, so §17.5.5's clipping of "spanned rows and
columns that intersect the collapsed column" is cut out in layout rather than clipped afterwards
(`a_collapsed_column_stops_a_cell_reaching_across_with_it`). Its cells are dropped for the placement
pass only — `laid_slots` builds that list and the grid keeps every cell it always had, which is what
lets the columns be measured as though nothing had gone. Down nothing moves: a row is as tall as its
standing cells ask whatever a column beside them cost.

Two readings the section does not reach were settled by measuring. The room a column gives up leaves
the table: an `auto` table is narrower by the column and its gap, and what stands beside it has the
room, which is what "made available for other content" asks. A table *told* how wide to be is the
exception, the width having been promised: the columns left standing divide the whole of it. And a
cell that *begins* in a gone column starts at the edge that column stood at, that column's width
being asked for nowhere else in the engine — which is why it is worth knowing the answer.

Verified by 9 new tests, 227 layout and 811 workspace, fmt clean, and by mutation, that being the
only evidence any of it holds: switching the reading of the value off fails 7, measuring the column
only after it has been given back fails 1, counting a gap across a gone column fails 1, counting one
at its edge fails 1, spending the table's outer gap on it fails 2, laying its cells down anyway
fails 6, and giving nothing back fails 8. Two of those survived the tests as first written and are
the reason those tests were added: the distribution refusal, which shows only on a cell beginning in
a gone column of a table stretched wider than its columns ask, and the gap at a gone column's edge.

## [`3`](https://github.com/michielvgrootel/rustbrowser/commit/34bf8f8) — A hidden cell takes its border off the list with its colour, and the painter is never asked why

The sentence two entries down, in the `a` entry, improved on what it described. It credited `list.rs`
with hiding a collapsed cell's border, when that commit's orb-paint half is tests alone and the test
in it compares background fills. The behaviour was right; the reason it is right is somewhere else,
and the edges had never been measured at all.

`paint_box` gives a box its own background, borders and shadow only where `visibility` is `Visible`,
and `collapse` is not — `paint_text` asks the same question of the words — so nothing in the painter
knows the value exists. That is why `a` needed no paint code, and it is also why the free ride is
worth holding with a test: a gate loosened later takes the ride away without anyone having decided
to.

The new test measures a bordered cell rather than a coloured one, which is the case the Log had
claimed and nobody had looked at: `"b"` while visible, `""` hidden, `""` collapsed. Loosening the
gate to `!matches!(visibility, Hidden)` fails it and `a_collapsed_cell_paints_as_a_hidden_one`
together, and tightening it back passes both — the only evidence that either test holds anything.

## [`7`](https://github.com/michielvgrootel/rustbrowser/commit/73e2278) — A hidden part is walked past at its full reach, whichever end of the table wrote it

Two tests for the row-collapse rule below, in the two places it was not yet held.

The parts of a table are not laid down in the order the page wrote them: the head rides to the top
and the foot to the bottom. Each part then reads *its* rows out of the grid's slots at the offset
the parts before it left, so a part that §17.5.5 has hidden has to be walked past at exactly the
right distance — one row too few and the part after it reads the gone part's row as its own.
`a_collapsed_part_written_out_of_order_leaves_no_row_behind` holds that by comparing a head written
last and a foot written first, both collapsed, against a table the part was never written into: the
rows left stand where they stand there, and the table is no taller for a part it has lost.
Comparing against the absent twin rather than against figures holds the leftover rows and the
leftover seams in one assertion.

`a_hidden_row_is_left_out_of_a_fixed_table_too` holds the same rule on `table-layout: fixed`, where
the columns are settled before a word of the body is read: every cell left stands in the column and
row it stands in with the hidden row absent.

Both fail on the mutation they were written against — `next += part.rows().len()` become
`next += 0` — which is the only reason to trust them. 218 layout tests, 801 workspace.

## [`a`](https://github.com/michielvgrootel/rustbrowser/commit/af72893) — A hidden row gives back its room and keeps its columns, and the table is not measured again for it

`visibility: collapse` on a `table-row`, `table-row-group`, `table-header-group` or
`table-footer-group` takes it out of the table (§17.5.5): the table renders as if the row were
missing, and the room it would have taken is made available for other content. Elsewhere the value
is `hidden` — on a cell it computes to `hidden`, and outside a table there is nothing to collapse.
Only these four display types are treated as collapsing; `collapsed_is_only_hidden_outside_a_table`
holds the rest to that.

**Layout** (`crates/orb-layout/src/flow.rs`). `is_collapsed_row` asks the *row*, not the part the
page wrote the value on, because the value inherits: a row that answers `visible` back inside a
collapsed `<tbody>` is laid down with the rest, and a group is gone only when every row of it is
gone (`a_row_that_asks_to_be_seen_is_seen_inside_a_collapsed_group`). A gone row generates no box,
takes no height, and costs the vertical half of `border-spacing` it would have been parted with —
the gap parts cells, and a row that is not down has none to part
(`a_collapsed_row_costs_its_border_spacing_too`). `part_is_collapsed` carries the same reasoning up
to the group: its box goes with its rows, and a gone group between two standing ones leaves the one
seam §17.6.1 parts cells with rather than the two it would have had to part
(`a_collapsed_group_goes_out_of_the_seams_as_well_as_the_rows`). An empty `<tbody></tbody>` is not a
gone one — it was written empty rather than hidden, and keeps the part of the table's box it always
kept. A table whose every row is gone takes no outer gap at all.

"Does not otherwise affect the layout of the table" is read strictly: the grid is measured with the
hidden rows still in it, so their cells' min- and max-content widths and their `rowspan`/`colspan`
claims still decide the columns (`a_collapsed_row_leaves_its_room_and_keeps_its_columns`,
`a_collapsed_row_leaves_the_columns_its_cells_claimed`). A hidden row's cells are measured as though
the row stood; only the height it took and the gaps around it are given back.

`rowspan` is where the two halves meet, and it is what the commit's second clause is about. A cell
reaching down is measured against the run of rows it was written across (§17.5.2.1), but only the
rows actually laid down make that run: `run_space` now takes a `hidden` mask built by `tally_rows`,
a collapsed row lends neither its height nor a gap to a cell reaching through it, and the height a
too-tall spanning cell has to give back is shared only among the visible rows of its run. That is
the section's *clipping*, arrived at in layout rather than by adding a clip item to the paint list
(`a_collapsed_row_stops_a_cell_reaching_down_with_it`,
`a_tall_cell_shares_its_height_with_the_rows_left_of_its_run`).

**Paint**: a cell of a collapsed row never reaches the painter — layout hands it no box, so there is
nothing left to hide. The value written on a cell itself is the other case, and it needed no painter
change at all: `paint_box` gives a box its background, borders and shadow only where `visibility` is
`Visible`, and `collapse` is not, `paint_text` asking the same question of the words. A collapsed
cell therefore loses its colour and its edges together, which is the half a table cares about — its
rules are drawn from the cells' own boxes, and a cell that hid its colour but kept its border would
leave a line down the table where it stood. `crates/orb-paint/src/list.rs` took tests for this and no
behaviour (`a_collapsed_cell_paints_as_a_hidden_one`, which compares fills); the edges are held two
entries up, in `3`.

Left undone when this was written and since taken up in `c`: `visibility: collapse` on `<col>` and
`<colgroup>`, which was expected to need a column genuinely taken out of the grid and the table
re-measured, and turned out to need the grid left exactly as it was and the column's own room handed
back after it had been measured. Still undone: ink clipping for words that overflow a spanning cell
whose box was shortened by collapsed rows under it — the box is right, the words spilling out of it
are not yet cut.

A note found while measuring this: a table's own `height` is never handed down to its rows in this
engine — even with nothing collapsed, rows keep their natural heights and sit at the top of a taller
table. A collapsed row claims none of that height either, so collapse is at least consistent here;
§17.5.2.2 row-height distribution is its own unbuilt thing.

Verified by 216 layout tests then, and by mutation: switching off the row collapse, the group
collapse, and the reaching-row interaction each fails the tests written for it.
