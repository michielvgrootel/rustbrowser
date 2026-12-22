# Log

One entry per commit that changed how the engine behaves, newest first. The letter in brackets is the
first character of the commit's address and the words after the dash are that commit's subject, so an
entry can be found from `git log` as easily as from here. A rewording moves an address, and six of the
fifty-six newest entries kept the letter their address carried when they were written while their
links moved on to the new one — so it is the link that says which commit an entry is, and why two of
them can show `8` at once. A duplicate letter does not take a rewording of fourteen commits to arrive, either:
one commit below was reworded for accuracy before it was pushed, its address moved, and its entry
carries the letter the new address starts with. The fourteen newest entries need no such story either: they
open with `a`, `2`, `3`, `7`, `6`, `f`, `d`, `4`, `3`, `0`, `3`, `4`, `e` and `8`, plain letters whose addresses still start with them, and thirteen of the letters
these sixty-six headings open with are used more than once. The file's seven plain `8`s, its seven
plain `3`s, its five plain `c`s, its five plain `5`s, its four plain `f`s, its four `b`s, its six
plain `a`s, its `0` triple, its `2` triple, its three `e`s, its four `4`s and its `d` triple are the plainest kind of
duplicate, every heading over an address that really does start with the letter it was filed under,
where the eighth `8` and the sixth `c` are
letters addresses have moved away from — which is the difference this paragraph was written to
point out.

One part of that promise needs saying out loud. The fifty-six newest entries — `2`, `8`, `0`, `8`, `a`, `e`, `a`, `f`, `0`, `a`, `5`, `4`, `c`, `9`, `8`, `5`, `5`, `e`, `b`, `b`, `a`, `c`, `f`, `3`, `f`, `8`, `d`, `b`, `8`, `3`, `5`, `c`,
`1`, `8`, `a`, `b`, `c`, `2`, `5`, `8`, `4`, `c`, `e`, `8`, `4`, `3`, `0`, `4`, `3`, `d`, `f`, `6`, `7`, `3`, `2` and `a`, the `vertical-align` work, the `calc` term it left behind,
the three readers that were left folding, the three shapes of one property, the tracking that turned out to
be a fourth of those readers, the indent that was being measured before the block wearing it had a font to
measure with, the shadow whose three distances were weighed by the words that copy it, the box
shadow whose four lengths were weighed by the box that casts them, the ring whose stand-off was
weighed by the box it rings, the gap that parts a table's cells by the font the table ends up
wearing, the corner that was rounded by the font the box ends up wearing, the indent whose
share was answered by the block around it, the matrix that was weighed by nobody until the
painter took it, the prologue that reprocessed the tags it opened, the frameset that was
inserted into the body the parser had just left, the origin a page wrote that the fold
never read, the click that answered to the rect where layout left the box rather than to
the plane that carries its ink, the clip that cut the transformed group where its
contents were written rather than where its sheet lands, the delegate that placed
a flex or grid container's items where the block flow had stacked them, the grid
that named tracks the delegate had never been told of, the grid item that named
its lines, the delegate never having been told where it stood, the grid
template that repeated its tracks, the repetition having no road, and the grid
template that named its lines, the item standing on one by name, and the grid
template that drew its named areas, the item standing on one by name, and the fill
keywords that travelled as the repetitions they are, and the subgrid that
adopted the spanned tracks, the names and the gutters, and the grid-template
shorthand that set the rows, the columns and the areas in one declaration, the
word-break that cut the word where the line ran out, the word-spacing that
widened the gap between words, the hyphenation that broke the word, and the hyphen marked
where the line ended, and the line that broke between the CJK ideographs, `keep-all` keeping the
run whole, and the empty container that was handed to the delegate as its own item, and the pages that
stand between that were stepped past — keep the past tense. Fourteen of the commits
behind them were reworded into the past tense after they had been written, each heading following its
own message, while the forty newest were written that way from the start. Nothing
below `4` changes tense. Nothing the rewording moved changed either: every
commit it touched carries the tree it carried before, and the commit that moved this file's links to the new
addresses records how that was checked. The one commit moved since — its message reworded before it was
pushed, because it credited an entry with a claim the entry never made — was checked the same way, tree
unchanged and only its message differing.

This log begins with the `visibility: collapse` work; everything before it is only in `git log`.

---

## [`5`](https://github.com/michielvgrootel/rustbrowser/commit/5965003044c55bee37f7891f48a4791c97378e40) — Preserve inline flex and grid outer display

`inline-flex` and `inline-grid` were computed as `flex` and `grid`, erasing
the inline outer display. The boxes therefore filled their containing block
and left the line instead of riding on it as atomic inline-level boxes.

The style now keeps distinct inline variants. Tree construction, Taffy
translation, subgrid handling and paint ordering read the inner flex/grid
algorithm independently of that outer display. Intrinsic measurement uses a
measurement-only delegate pass so block-level items contribute to the inline
container's min-content and max-content widths rather than being stacked as
ordinary blocks.

Parser and layout regressions cover both displays, block-level items, line
continuation, delegated placement, padding/border accounting, and empty grids
with explicit tracks. The hermetic workspace suite and rustfmt are clean.

## [`a`](https://github.com/michielvgrootel/rustbrowser/commit/a0ad211144c368df9a0ea97c689ad0067296b417) — Adopted zero percentages keep their intrinsic pass

A subgrid adopting a parent track with a zero percentage could cap itself to
zero during the intrinsic pass. Generic length resolution treats `0%` as a
definite zero, but grid track percentages are `auto` while their own axis is
indefinite, even when their coefficient is zero.

Adopted track conversion now preserves that indefinite state for both
`fit-content(0%)` limits and ordinary percentage tracks. Once the parent grid's
resulting size is known, the final layout applies the zero ceiling normally.

Two regressions cover the intrinsic height and final zero-sized subgrid and
item; the complete workspace suite and rustfmt are clean.

## [`2`](https://github.com/michielvgrootel/rustbrowser/commit/22ffa16000b719eef1b858254cb47a8b5497a264) — Grid fit-content tracks reach the delegate

`fit-content(<length-percentage>)` was refused in grid track lists, so a grid
that named one of these tracks lost the declaration and sized the track as
content instead. The computed style now has a `GridTrack::FitContent` term with
its limit intact. The parser accepts it in explicit and implicit lists and in
counted repetitions, while refusing the function as a `minmax()` breadth or an
auto-repetition's fixed size, as §Grid §7.2 requires.

The adapter gives the track an automatic minimum and Taffy's content-sized
`fit-content` maximum. Fixed limits resolve in pixels; percentages remain
percentages on standalone grids so Taffy can use the track's own axis. A mixed
`calc()` whose percentage reference is initially indefinite gets an uncapped
intrinsic pass followed by a second pass against the resulting content-box
size, rather than becoming a zero-pixel ceiling. Subgrid-adopted tracks carry
the parent grid's resolution context, so their percentages do not get resolved
against the subgrid's own box.

Tests cover parsing and refusal, both axes, implicit and repeated tracks,
indefinite mixed calculations with decorations, and definite and auto-height
subgrids. The complete workspace suite and rustfmt are clean.

## [`3`](https://github.com/michielvgrootel/rustbrowser/commit/3a292bdc0e96a1a807896239a61a81f263b906a0) — Grid auto track lists reach the delegate

`grid-auto-rows` and `grid-auto-columns` were absent from the computed style's
property tables. A declaration naming either was therefore refused, and the
delegate's implicit-track fields stayed at their empty initial lists: an
implicit row or column could be auto-sized, but the list the grid wrote never
reached it.

Each property now has its own `Vec<GridTrack>` in the computed style. The empty
list is the initial `auto`; a written list keeps its track terms and cycles when
more implicit tracks are needed. The parser accepts lengths, percentages,
shares, intrinsic keywords and `minmax()` floors, while refusing template-only
syntax such as line names, repetitions, `none` and `subgrid`, as well as negative
breadths and flexible `minmax()` floors. Both properties participate in the
usual CSS-wide and `all:` copy paths, including `revert`, but ordinary
inheritance does not carry them to descendants.

The adapter translates the two lists separately into Taffy's `grid_auto_rows`
and `grid_auto_columns`, and does so only for a grid container. A flex container
that carries either declaration therefore keeps its flex layout. Tests cover
parsing and cascade behavior, implicit-track sizing and cycling on both axes,
column auto-flow, invalid track lists, and the flex-container boundary; the
workspace suite and rustfmt are clean.

## [`7`](https://github.com/michielvgrootel/rustbrowser/commit/791fd845a5db9d681b913ad8e2c3736ad262f913) — Three place shorthands read the block axis first

The three shorthands §Align writes over the six properties the entry below gave slots of their own
were not answered at all. `place-content`, `place-items` and `place-self` were names the door table
had never heard of, so the declaration was dropped in silence and the box was laid out on whatever
its longhands happened to open on: a page that wrote `place-items: center` to centre the items of
its grid got them left where they had always stood. What the three write is no seventh set of slots
but a second road to the same six, and the road is the one a page travels — a shorthand is how §5.2,
§6.3 and §7.3 invite a page to say both axes in one declaration.

Each now reads the block-axis component first and the inline-axis one second, which is the order
those sections give and not the alphabet's: `place-content` writes `align-content` and then
`justify-content`, `place-items` the two `items`, and `place-self` the two `self`s. A component
written once is written for both, so the second falls back to the first and not to the initial
value, and a component the engine cannot read refuses the declaration whole, the way `flex-flow`
does, so that neither half of a shorthand is ever left half applied. Because both slots are always
written together there is no longhand here for a shorthand to reset, which is also why the three
names are not in the table `all:` walks: the six slots they write are, and `all:` reaches them
through those alone, the rule `flex`, `gap` and `grid-template` already follow. The table `revert`
copies out of is a different question, and there the three are named, a page reverting by the name
it wrote them under.

Four tests, and the proof that they are about the gap and not about the plumbing: make the shorthand
refuse every declaration and all four fail while the rest of the suite stands — one grid centring
its items on both axes at once (§Align §7.3), one item taking the place its own `place-self` gives
it in each axis while its neighbour does not move (§Align §6.3), one grid packing its tracks to the
middle and parting its columns to the edges (§Align §5.2 with §Grid §10.5), and the parser reading
the two components in order and refusing the declaration whole when it cannot read one. Removing
only the three `copy` arms is the smaller proof, and it is the one worth writing down, because the
cascade's `revert` test had to be rewritten before it would bite at all: the cascade applies every
declaration in cascade order before it reaches a `revert`, so a `revert` with nothing above it to
undo copies a value the style was already holding and passes with or without the arms. The author
level has to declare `place-content` first, and only then does the missing arm show as the
author's own `end` standing where the UA sheet's `center` should have come back.

## [`6`](https://github.com/michielvgrootel/rustbrowser/commit/6fed89bcb13e7fc99e1bd1e432f5b4f478b20eb5) — Three alignment properties write the slots of their own

The door table answered for `justify-items`, `justify-self` and `align-content`, and answered for
the wrong properties while doing it: the first two wrote `justify_content`, the container's
distribution of its leftover space, and the third wrote `align_items`, the item's own place across
the line. A grid that asked to pack its tracks to the middle was asked instead to centre its
items, and one that asked to centre its items was asked to pack its tracks — two asks that are not
the same ask, and neither of them the one that arrived. None of the three was in the table `all:`
walks or the one `revert` copies out of either, so a page that wrote one had no way to take it
back.

Each now writes a slot of its own, and each slot opens on the value §Align gives it: `normal` for
`align-content`, which the keyword table has always folded to `stretch` and which both of those
containers resolve to anyway, and the two words that say nothing — `legacy` for `justify-items`,
`auto` for `justify-self` — which travel on as the `normal` and the `None` the delegate was already
handed, so that a page writing none of the three is laid out as it was laid out before. The
container's `align-content` and `justify-items`, and the item's `justify-self`, are the three the
delegate now carries to taffy; an item that is itself a block container is not told of the first,
and a container the flow walk does not delegate never reaches the field at all.

Five tests, and with them the proof that they are about the bug and not about the new fields: put
the three old arms back and all five fail while the rest of the suite stands. A grid packing its
tracks by the `align-content` it wears (§Grid §10.5), the same container spreading them with
`space-between` (§Align §4.3), one item standing where its own `justify-self` puts it while its
neighbour does not move (§Grid §10.3), `justify-items` parting the items from the edges of the
tracks they stand in (§Grid §10.3), and a wrapping flex container packing its lines (§Flexbox
§8.4). The three `place-*` shorthands are still unanswered, and are the next gap to take.

## [`f`](https://github.com/michielvgrootel/rustbrowser/commit/f6c7ef0db15492cac44f942d08ae1bbc2f10b20d) — A flex-flow shorthand is read in either order

The census of the capture's eleven sheets — every property name they declare, set against the
names the door table answers — left one live gap on the layout side: the shorthand. The front
page's community block is told its flow with `flex-flow: row wrap` from 1504px and 1848px up,
and the door table had no arm for the name at all, so the declaration was refused in silence and
the block kept the `flex-direction: column` the 720px rule gave it — a column where the sheet
asks for a wrapping row, at the two widths that ask.

The shorthand now reads its two components in either order, each of them once and either of them
alone, and a component it cannot read refuses the declaration whole, settling into locals before
any of them reaches the style. The capture at 1280px wears the column rule and does not move:
its tree dumps line for line the geometry it had before, the shorthand having work to do only at
the widths the capture is not rendered at.

## [`d`](https://github.com/michielvgrootel/rustbrowser/commit/df0446c7ef08610d84ce67eed132e0f41da9880c) — A static box is shifted by no inset

The capture's searchbar wears two classes at once, the open one and the static one, and the sheet
answers the static class with `position: static` beside the base rule that still wears
`top: var(--site-menu-height)` for the fixed form it overrides. The engine's relative shift bailed
out of the absolute and the fixed boxes and shifted every other one by the insets it wore — among
them the static searchbar, which has no office for its insets at all — and painted it a menu
height below its flow place, on top of the category bar whose own negative margin already pulled
it up under the search input.

The shift now answers the positioned boxes alone — `relative`, and `sticky` riding along with it
until a scroll offset gives it work — and a static box keeps its flow place whatever insets it
wears, §9.4.3 giving them no office there. The searchbar stands at the height of the menu wrapper
that precedes it in the flow, the chips clear its padding, and what still parts the two is the
sheet's own `-1.5rem`, worn by the bar at this width.

## [`4`](https://github.com/michielvgrootel/rustbrowser/commit/42f358b3b9719d6aeaaf72ec6711bbf4cfdbd955) — A calc() term may open with its own sign

The capture's sheets slide the maroon menu bar away with `translateY(calc(-1 * var(--site-menu-wrapper-height)))`,
and the same shape stands over the searchbar and the sticky nav; the calc parser read a product's
sides whole, but a term's token scan stopped at `+` and `-` because elsewhere those are the
operators a sum reads, so a term opening with its own sign — `-1` — was no term at all, the sum it
opened was refused, and with it the declaration: the bar stayed under the header it was told to
leave, and the sidebar pane that was to slide out of sight never moved at all.

The sign now joins the token once where a term opens with it, and a sign with no figure after it is
still no term; `-1 * 48px` folds to `-48px`, the matrix carries `-48` into the paint, and a render
with the class on and off differs by the bar alone.

## [`3`](https://github.com/michielvgrootel/rustbrowser/commit/3ad063ea7a2c10a722e9591fe6e1d1239bc74bc8) — text-wrap: nowrap keeps the run on one line

The sheet wears `text-wrap: nowrap` over a button's label, and the engine knew no such property:
the declaration was refused as an unknown name, and a narrow box broke its run at a word gap — the
label stood on two lines and was taller than the button wearing it.

The property is answered now in the keyword that matters: `nowrap` is the breaker's second refusal
after `white-space: nowrap`, and a run that may not break offers no cut at all — not between words
either — so its min-content width is its max-content width and the box holds the one line and lets
it overflow. What the capture's own label still does with the system font standing in for the
site's webfont is a matter of glyph widths, not of this property.

## [`0`](https://github.com/michielvgrootel/rustbrowser/commit/01d4bb67dccbdeed412099ced561541f6e492b6c) — The logical insets and sizes read along the writing mode

The capture's sheets write their insets and sizes in logical names — `padding-inline` fifty-seven
times, `padding-block` forty-six, `margin-inline` forty and `margin-block` twenty-five, with
`inline-size` and `block-size` and their min- and max- forms beside them — and the cascade knew no
such names, so every declaration wearing one was refused and the padding it asked for never
arrived: the menu bar's links stood shoulder to shoulder in one word, and the boxes that asked for
a logical inset stood at their content.

The family is answered now the way the physical sides are: one value to two, mirrored start-first
and end-first, `auto` on the sides that take it and `none` read as `auto` on the max- forms; in
the engine's one writing mode, horizontal-tb left-to-right, the inline pair is left-right and the
block pair top-bottom. The links stand apart in the bar and the boxes that asked for a logical
inset wear it.

## [`3`](https://github.com/michielvgrootel/rustbrowser/commit/3df12f864562c5926a5056d1482c35d1d287d06c) — A flex item is measured against no width

The menu bar came back as an empty maroon band after the calc fix: the logo item wore the
container's whole width and pushed the navigation links past the right edge, out of sight. The
item carries `flex-basis: 9.75rem` and holds a `width: 100%` icon inside it, and the delegate asked
the item's content for its size against the container's own width: the percentage answered with
the container's figure, the item's min-content became the whole row, and the automatic minimum
clamped the item past its basis while the links shrank to nothing beside it.

An intrinsic measurement is of an indefinite containing block, and the engine's marker for one is
a zero available width: `Length::resolve` reads a zero containing width as indefinite and lets the
percentage fall back to `auto`, the way css-sizing reads a percentage in a contribution. The
measure now asks with no width of its own, the logo keeps its basis, the links stand in the bar,
and four tests pin the basis, the auto-width container, the custom element and the percentage
that started this.

## [`4`](https://github.com/michielvgrootel/rustbrowser/commit/40233b5839bf604f28233023372c9cfc28f04e13) — A calc() product takes its operators whole

Tweakers' page grid sizes the page's content column with a calc() over two products of a
parenthesised number and a length, and the calc parser read only bare numbers as the
right-hand side of `*` and `/`: it took the `1` of `1rem`, stopped at the `r`, ended the
sum there and handed the remainder on unread, so the content column sized at 1px and the
feed's cards at nothing beside it. The zero-width grid the earlier entries recorded as a
sizing gap was this — a parser leaving its reading unfinished — and the box dump, which
now answers the computed track lists beside the boxes, showed the collapse from the other
side.

The right-hand side of a product is taken whole now: a bare number on one side scales the
other's figure, a length or percentage takes the number the left side carries and is scaled
by it, and a quotient over a non-number is refused. A sum that leaves characters behind, or
a parenthesis it cannot close, fails at the declaration instead of arriving as a quiet
wrong figure; the content column sizes to its calc and the feed's cards beside it.

## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/8a8887354552b71bf4b147dfebd25663cd38623f) — An unclosed SVG no longer swallows the rest of the page

A capture of tweakers.net kept its editorial feed in the DOM and out of the box tree: the feed's
cards were parsed as children of an SVG `<path>` element, the cascade never styled them, and the tree
builder skipped their subtree whole. The path had been left open — foreign content does not
self-close — and every end tag after it, `</svg>` included, walked the stack of open elements and gave
up at the foreign barrier, leaving the icon open over everything that followed.

End tags inside foreign content now walk through the foreign subtree to reach the element they close,
and a start tag on the breakout list (`div`, `p`, `table` and kin) pops the foreign subtree before it
is inserted as HTML. The feed parses where the page wrote it, and a box-tree dump of the capture
walks 2231 boxes with the feed's cards in their named rows. The width is still missing after that:
the page grid sizes its tracks from custom properties the engine resolves per element, and on this
page they collapse to nothing, so the cards carry height in the right rows and no width. That gap is
recorded here rather than fixed, because it is a sizing story and not a tree story.

## [`e`](https://github.com/michielvgrootel/rustbrowser/commit/e6704505063294b07cb6530ed70121e443f69ace) — A media query written as a range no longer silently fails

Tweakers' sheets spell their breakpoints `(width >= 1160px)`, the Media Queries Level 4 range form,
and the engine read every one of them as unparseable: the feature parser looked for the level-3
colon, found none, and answered "does not apply" for the blocks that turn the frontpage's named-area
grid on. Every responsive block in every sheet written in the range form was dead at every width.

`feature()` now recognises the range form — one-sided and two-sided, with the four comparison
operators — and evaluates it against the width and height the viewport carries. The colon form and
the bare features keep their old paths, and a range over a feature the engine has no value for still
does not apply. With both of these commits in place the capture's feed reaches the box tree with its
structure and its height intact.

## [`4`](https://github.com/michielvgrootel/rustbrowser/commit/4579e333d1107ce7d7fe7ee9e7573b51a6884f81) — A stray character in a selector no longer stops the sheet

A page captured from tweakers.net rendered blank, and the window hung on it. Timings taken stage by
stage — read, parse, sheets, restyle, box tree, layout — put the hang in the sheets, and the sheet
that hung was the framework layout sheet, which opens with a UTF-8 byte-order mark: the kind a
Windows editor or a CDN leaves in front of a file, and the kind a browser drops before tokenising.

The mark was the trigger and not the disease. A BOM is one character no compound can consume: not an
identifier start, not whitespace, not a combinator. The selector loop found an empty compound, found
no combinator to join it with, consumed nothing, and started the turn over at the same position —
forever. Any character a compound cannot read does the same — `a!b`, `a@b`, a soft hyphen — and one
stray character in one selector stopped the whole sheet, and one sheet stopped the page, which is the
opposite of what the parser promises at the top of its file: a page with one typo must still render.

The loop now notices the turn that consumed nothing and drops the selector, the way it already drops
`.` or `b >`, and a leading mark is dropped before tokenising, as browsers drop it, so a sheet that
starts with one reads the same as the one without. A second mark is an ordinary character and mars
its selector like any other. The page that started it loads end to end — 83 requests, 3847 nodes,
2127 rules, 174 boxes — and the suite carries one regression test per layer.

## [`c`](https://github.com/michielvgrootel/rustbrowser/commit/c08efda54bdf8096abab54eb3dbb27e69e15f1e6) — A script can now write the document it runs in

A page that built its markup from a script saw none of it: the realm handed scripts a document that
refused late writes, so `document.write` and the consent managers, ad frames and older pages that lean
on it wrote into a void. The document now carries the writer the script holds — writes append to the
live tree, the parser state follows them, and a page assembled from script lays out and paints the way
a browser paints it.

## [`2`](https://github.com/michielvgrootel/rustbrowser/commit/227be93c9284dd544065ff1a5a2c8ab4d6471b3c) — The pages that stand between were stepped past, and `--stop-at-gates` was added to leave them

A consent gate is a page that is not the page. The thing worth reading is behind it, and what the gate
holds is the callback the site would have been handed once a reader agreed — so every subcommand opened
the gate and reported the gate, and a page behind one could not be read by this engine at all: the
title was the gate's, the links were the gate's, and the render was the gate's.

Every subcommand now starts at `open_past_gates`, which steps past the gate and says on stderr what it
did, because a reader comparing two runs of a command needs to know that the second one went somewhere
else first. The gate is recognised by the host that runs it rather than by what the page says about
itself: the page's wording is written by a script from another domain, and a reader should not have to
know that to get a straight answer. The list names consent platforms rather than publishers, since the
publishers change and the platforms they rent are the stable part; three TLDs of one platform are three
entries, and a publisher's own site is never a gate whoever it belongs to. Only the gates named there
are stepped past, and only once — a callback that leads to another gate is reported as the gate it is
rather than chased.

**The panel is not clicked, because the callback it would have sent is read instead.** The panel that
would normally be clicked is drawn by a script this engine does not run, so the callback is read out of
the document and asked for directly: the same request the panel's own button makes, and the reason the
site's cookie arrives without anybody pretending to have clicked anything. Both places it can be are
looked at, since the two are the same address — a link the panel drew, or the callback the gate's own
script was handed — and the second is the one that survives a panel that never got drawn, which is the
usual case. It is read out of the first `decodeURIComponent('…')` and percent-decoded, a gate handing
its callback over encoded and letting the page decode it, which is how the address is written down
rather than how it is meant to be read; a `%` that is not an escape is copied through as it stands, so
a document that wrote one literally still gets the address it meant.

The walk happens on the same tab rather than a new one, because a new tab would start with a new jar
and the cookie the gate leaves behind is the whole point of walking through it. What the gate said is
dropped on the way, so the report afterwards is about the page that was reached and not the walk here.
`--stop-at-gates` is the one way to see the gate itself, which is worth having when the question is
what a site asks rather than what it shows.

Eight tests. Seven at the unit level: the gate named by the host that runs it and no other, on three
TLDs and against a publisher, a non-gate and a malformed address; the callback read out of a
`decodeURIComponent` call, and out of nothing at all; `%2F` back to `/` with a literal `%` copied
through and a trailing `%` left standing; the callback read out of a gate that drew its panel's link,
out of a gate whose panel never got drawn, and the absence of one in a gate holding neither; and the
walk itself, which lands on the page behind the gate and reports that page rather than the walk. One
integration test drives the binary and confirms a page that is not behind a gate is answered the same
way either way the flag is set, and says nothing about a gate that was never there. The unit tests
write their fixtures to a directory of their own and canonicalise it, since a callback is resolved
against the address it was reached by and a temp directory handed out as a symlink resolves to a
different one. 1048 workspace tests, fmt clean.

**What this did not touch**: the gates that are not named. A consent wall this engine does not know by
host is left standing exactly as it was handed over, and the flag is the only way to see it — which is
the honest answer rather than a heuristic, since reading a page's own wording would make the engine's
behaviour depend on how loudly a site advertises itself. No click is synthesised and no cookie is
forged: the callback is asked for the way the panel's own button asks for it.

## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/85d3bfdd732e4b34a97179da958eed0cb9001f86) — An empty flex or grid container was handed to the delegate as its own item

The delegate was handed a container with nothing in it as though it were one of its own items, and the
hand-off was a trap rather than a shortcut. A root fed no children is a *leaf* to the delegate, and a
leaf is measured — so the measure function was asked a question with no context behind it, the
container having been given none for being the root, and the only box left to name was the container
itself. Naming it laid the container out as one of its own items, which came round to the same
hand-off, which named the container again: the recursion had no base case, and a page with an empty
`display:flex` div in it ended the process with a stack overflow rather than with a layout.

**§Flexbox §4 makes the items the container's content, so with no items there is no content height.**
The empty answer is right in the spec's own terms and not merely the safe one: a flex container's
content is its items, and a container with no items has no content to be tall by. A grid says the same
through its rows — §Grid §7.2's tracks are where items go, and with no items going anywhere there is
nothing to measure, however many tracks the template declares. Two guards follow, and neither is a
special case bolted onto the delegate. The hand-off is refused outright when there are no items, and
the container reports the height of its content box and nothing else; and the measure function answers
a contextless question with a zero outer size rather than with a box that cannot be measured here,
which is the question it would otherwise have answered by re-entering itself for ever.

**An absolute child was never an item, so refusing the hand-off costs it nothing.** An
absolutely-positioned child of a flex container is out of flow and is not made a flex item, so there
was never an item there to be missing. The out-of-flow children are still pushed for the block path to
place against the content box they were always going to wait at, and the container's height stays the
content box's: a flex or grid container roots a formatting context, so no margin collapses out of it
and nothing escapes through either edge.

Three tests: an empty flex container is nothing rather than its own item, and the box below it is not
held down by a height that was never there; an empty grid container under a two-column template is
measured as nothing rather than as itself; and an absolute child of an empty flex container still waits
at its content box, the place the block path would have given it. Both guards were lifted together to
check the tests catch the bug rather than describe the fix — the suite came back as a stack overflow,
which is the pre-fix behaviour and not a failure. 1040 workspace tests, fmt clean.

**What this did not touch**: the delegate itself, and the flow that feeds it. The container still roots
a formatting context and still gets its width settled by the walk above before taffy is asked; what
changed is only what happens when there is nothing to hand over. Block containers, which never reached
the delegate, are untouched, and so is the item path — a container with children is laid out exactly
as it was before.

## [`0`](https://github.com/michielvgrootel/rustbrowser/commit/0cd71ef6c35b87dc8c70460177a26af7550725d1) — The line broke between the CJK ideographs, and `keep-all` kept the run whole

The entry above left the line-breaking rules waiting still — "The line-breaking rules that would give
`word-break: keep-all` something to suppress are still untaken: a run of characters no space falls in,
a CJK sentence say, still rides over the edge of the line it cannot fit" — and this is the entry that
takes them. The property was never the piece that was missing: `word-break` was parsed, computed,
inherited and stored, and the run it was written to govern reached the breaker as one word, because
the breaker knew only where the spaces were. `keep-all` had a rule to forbid and nothing of the run's
to forbid it of.

**§5.1 specifies soft wrap opportunities between letters, and the list is Unicode's, not the
engine's.** §CSS-TEXT-3 §5.1 does it by "treating non-letter typographic character units belonging
to the NU, AL, AI, or ID Unicode line breaking classes as typographic letter units for this purpose
(only)" — that is, UAX #14 is the list, and `normal` means "words break according to their customary
rules". So the algorithm is not reimplemented here: the tree already carried `unicode-linebreak`
0.1.5, the reference Rust implementation of UAX #14, as a dependency of cosmic-text 0.19, and
frits-layout now names it directly rather than reaching for it through the shaper. A new `linebreak`
module wraps it in one function, `opportunities(word, word_break)`, returning the byte offsets into
the word at which a line may break. Only `normal` reaches in. `keep-all` returns none, and
`break-all` and the deprecated `break-word` return none too — §5.1 has `break-all` treat letter
units "as ID" so the breaker may cut there of its own accord, and a word already cut at every
character has nowhere for the algorithm to add. The end of the word is left out of the list: that
end is where the next atom begins, not a break inside this one, so four ideographs carry three
places to break between them.

**`keep-all` forbids exactly what UAX #14 offers, and nothing else.** §5.1: "Breaking is forbidden
within 'words': implicit soft wrap opportunities between typographic letter units ... are suppressed"
— and "In this style, sequences of CJK characters do not break." A run of ideographs is a run of ID
characters, so under `normal` every gap between two of them is an opportunity and under `keep-all`
every one of those gaps is taken away; that is the whole of the keyword, and the reason a Korean
sentence written without spaces stays whole where a Latin word never was breakable to begin with.
UAX #14's prohibitive rules come with the crate rather than being written here — a line does not
break before a closing punctuation mark or after an opening one, nor between a letter and the
combining mark that follows it — so `汉。` offers no break between the two, the U+3002 forbidding
one before it.

**The break is taken after hyphenation and before `overflow-wrap`'s last resort.** `Atom::Word` grew
`lb` beside `cuts`: the hyphenation opportunities §CSS-TEXT-4 §6.3.1 gave it, and now the UAX #14
opportunities alongside them. The flow tries the three in order — the conditional hyphen and the
dictionary first, then the algorithm's own places, then §5.4's cut for the word no line of this width
will hold — and each break rebases what it does not spend: the tail that opens the next line carries
the opportunities after the cut, shifted to the string the tail now wears, while the head's are spent.
`break_uax14` leaves no mark behind the break where the hyphenation break wears U+2010, because UAX
#14 marks nothing; and a word no opportunity fits moves on whole, where `overflow-wrap` may yet have
its say. The opportunities are searched with `partition_point` rather than scanned, a word only
growing wider as it goes, so the last one that fits costs as many measurements as the word has places
to break — heads the width cache has seen by the time a later line asks about one again.

**Intrinsic sizing hears the run.** §5.1 closes with "The effects of `word-break` are taken into
account when computing intrinsic sizes", and that reaches `min_content_width`, which now asks for the
`word-break` of the text it measures: a CJK run under `normal` is only as narrow as its widest
character, and the same run under `keep-all` is the whole run, because the breaks that would let a
box shrink-wrap it are the very ones the keyword forbids. `break-all` and `break-word` already reached
in here and still do, in the branch below.

Seven tests: the opportunity sets at the unit level in five — a CJK run breaking between every two of
its characters and nowhere at its end, `keep-all` forbidding those same breaks, `break-all` and
`break-word` carrying none of their own, a Latin word carrying none between its letters, and no break
before a closing punctuation mark — and at the layout tree in two, the run wrapping under `normal` and
staying whole under `keep-all`, and the min-content width of a CJK run reaching one character under
`normal` and the whole run under `keep-all`. 1037 workspace tests, fmt clean. The page through the
binary was written and then dropped: the same sentence rendered twice over gave three ink bands under
`normal` and two under `keep-all` in a 640×400 PNG, while the layout probe reported one line for the
`keep-all` page — the extra band is the paint of the CJK fallback glyphs and not a second line, so
the ink count does not track the line count and a test asserting either would assert a number the
engine's own layout disagrees with. A CJK line box is also slightly taller than the nominal
`line-height` under the default font, so a height assertion there has to sum the real line heights
rather than multiply them.

**What this did not touch**: the class tables and the rule set are the crate's own rather than a
hand-rolled copy of them. The `line-break` property's tailoring of the same rules (§6.2, whose
`strict` and `loose` values widen or narrow the kinsoku sets) and `text-spacing-trim` are not
modelled, and the scripts that break by lexical resource rather than by rule alone — Thai and Khmer,
which break at word boundaries a dictionary must find — are broken here by rule alone, as they were
before. The block flow is untouched, and the shaper was asked nothing: the run is the breaker's to
cut, on top of the letters the shaper shapes.

## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/817139ad0c1b2408543a8b0bf10dc35fd943bd9f) — The hyphenation broke the word, and the hyphen marked where the line ended

The entry above left `hyphens` waiting still — "hyphenation keeps its waiting, and with it the
line-breaking rules that would give `word-break: keep-all` something to suppress" — and it was
waiting further up the road than that entry knew: the property was not even parsed. This is the
entry that gives it a road anyway: §CSS-TEXT-4 §6.3.1's `none | manual | auto`, computed style and
inherited, initial `manual` — the soft hyphen honoured, the dictionary not, neither taken by
`none`.

**§6.3.1's grammar is `none | manual | auto`, and the soft hyphen is never ink.** `manual` is the
initial value, and `none` takes the conditional hyphen back: words are not hyphenated "even if
characters inside the word explicitly define hyphenation opportunities". The conditional hyphen —
U+00AD SOFT HYPHEN, `&shy;` in a page — is lifted out of the word whatever the value says, a
control character for line breaking rather than a letter; it becomes an opportunity only under
`manual` and `auto`, and the mark a break leaves is U+2010 HYPHEN, the typographic hyphen §6.3.2's
`auto` leaves to the language's conventions. The opportunity §6.3 introduces is a place within the
word, not a space between words: the word stays one atom until the line runs out, and the break
then splices the head — wearing the hyphen — and the tail where the one word stood.

**`auto` adds the dictionary's places, and a conditional hyphen beats them.** §6.3.1: words "may
be broken at hyphenation opportunities determined automatically by a language-appropriate
hyphenation resource in addition to those indicated explicitly by a conditional hyphen" — but
"automatic hyphenation opportunities elsewhere within a word must be ignored if the word contains
a conditional hyphen". A word carrying one of its own is hyphenated at those alone; a word without
takes the dictionary's. The section's permissive fallback — a portion still too long after the
conditional hyphens are spent, where "an automatic hyphenation opportunity may be used" — is left
to `overflow-wrap`, which is this engine's answer for a word that will not fit whatever breaks it
offers.

**The dictionary is nine patterns, not a language's resource.** §6.3.1 conditions automatic
hyphenation on knowing the content language and having "an appropriate hyphenation resource" for
it, and this engine has no language tagging to condition on — so the resource it knows is one set
of patterns, worn for every language. Liang's algorithm over nine suffix patterns — `1ness`,
`1ment`, `1less`, `1ful`, `1tion`, `1sion`, `1ship`, `1hood`, `1dom` — hyphenates the common
English suffixes at the places English itself hyphenates them (`happi-ness`, `move-ment`,
`ac-tion`, `ten-sion`, `friend-ship`, `child-hood`, `king-dom`) and leaves every other word whole:
the short words a too-general suffix would cut ride whole too, a break at either end of a word
being no break at all. The patterns are the TeX files' own form — letters and digits, the digit
sitting where the break may fall — and the algorithm is Liang's: the strongest pattern wins a
place, and a place with an odd priority is an opportunity.

**The break is taken before `overflow-wrap`'s last resort, and the sizes hear it.** A hyphenation
opportunity is a soft wrap opportunity within the word, so the breaker tries it when the word does
not fit what is left of *this* line: the head takes as much as fits, ending at the last
opportunity where head and hyphen together fit, and the tail opens the next line with the
opportunities after the cut rebased to it. `overflow-wrap` still answers for the word no
opportunity fits, and `keep-all` still has nothing to suppress — a hyphenation opportunity is not
an implicit break between letters, it is a place the word itself offers. Intrinsic sizing hears
the opportunities the way §6.3's note says — "hyphenation opportunities are considered when
calculating min-content intrinsic sizes" — so a box that shrink-wraps the text may be as narrow as
its widest fragment, hyphen included; and neither width hears the soft hyphen, which is never ink.
The width cache needs no new key: the heads are strings the cache has seen by the time a later
line asks about one again.

Nine tests: the parser's three readings and the initial value — `manual` worn until a sheet says
otherwise — with the inheritance and the values of its neighbours refused rather than taken for
them; the dictionary at the unit level in two, the nine patterns at the places English hyphenates
them and the soft hyphen lifted and turned into an opportunity only where asked; the breaker at
the layout tree in five — `manual` breaking at the conditional hyphen with the hyphen the break
was marked with, `auto` breaking where the dictionary says, `none` keeping the word whole and
hiding the soft hyphen, the conditional hyphen beating the dictionary under `auto`, and
hyphenation reaching the min-content width of a box that wraps its text. Then one page through the
binary, where the same word is written twice over: told `manual`, it breaks at its soft hyphen
with the hyphen the break was marked with and the tail on the line below; told `none`, it rides
past the right edge of the box on one line — the ink of the letters counted in both, so the break
moved the word about rather than losing part of it. 1030 workspace tests, fmt clean.

**What this did not touch**: `hyphenate-character` and the four `hyphenate-limit-*` properties
keep their waiting — the engine's one dictionary writes U+2010 and offers every opportunity it
finds, where `hyphenate-limit-chars: auto` would hold back the first and last letters of a word.
The line-breaking rules that would give `word-break: keep-all` something to suppress are still
untaken: a run of characters no space falls in, a CJK sentence say, still rides over the edge of
the line it cannot fit. The block flow is untouched, and the shaper was asked nothing: the hyphen
is the breaker's own to add, on top of the letters the shaper shapes.

## [`a`](https://github.com/michielvgrootel/rustbrowser/commit/a128d7c51b828742f598df3a7b6ad35db22ac375) — The word-spacing widened the gap between words, and the ink moved right with it

The entry above left `word-spacing` waiting still — the last of the two
spacings this engine parsed but never read, its figure folded to pixels where
it was written, because cosmic-text 0.19's attributes carry tracking alone and
the word gaps of a shaped run were the shaping's own business. The shaping it
would travel to never took one. This is the entry that gives the property its
road anyway: §CSS-TEXT-4 §8.1's `normal | <length-percentage>`, computed style
and inherited, read by the line breaker — which owns the word gaps the shaper
does not.

**§8.1's grammar is `normal | <length-percentage>`, and neither half is folded
where it is written.** `normal` computes to zero, the length the style struct
starts on. A length is kept whole — pixels, `em`, `ex`, a share, a `calc` of
them — for the font of the box that wears it to weigh, `rem` and the viewport
terms folding where they land as they do for every other property; a share is
kept as a share, the section's note resolving it "against the used font-size
of the current element", "unlike em units which are resolved against" the font
of the declaration. A bare number is refused, the spelling `line-height` keeps
for itself. Inheritance folds the two halves their own ways: a length comes
down as the distance the box above measured, the rule `letter-spacing`
follows, and a share travels as the share it was written as, the rule
`text-indent` follows — weighed by the font of the box that ends up wearing
it.

**The distance is extra spacing on top of the font's own.** §8.1 gives the
space the font itself allows and makes the property add to it, so the gap the
breaker places is the font's own space weighed plus [`FontSpec::word_gap`],
and a negative value narrows the gap the way a negative tracking crowds the
letters. The tokenizer widens every `Space` atom it emits by that distance, so
the gap a word carries into the breaker's fit arithmetic and out onto the page
as ink is one figure — and a gap wide enough sends the second word to its own
line.

**The max-content width hears it, and the min-content width does not.**
`content_widths` adds the distance per word gap to the max-content width,
counted the way the tokenizer emits the gaps — one per collapsible run, one
per preserved space, neither a forced break nor a `\r\n` pair — so a float or
an inline-block shrink-wrapping the text wraps wider by just what the spacing
asked. The min-content width takes no share: a gap is what a line breaks at,
and a line broken there holds none. The width cache needs no new key, for the
distance is added outside the shaping rather than asked of the font within it,
and the shaper is asked nothing new at all.

Nine tests: the parser's two readings the shapes §8.1 keeps — `normal`
computing to zero, pixels, `em`, a share and two `calc`s kept whole, `rem`
folded where it lands, a bare number, `auto` and `wide` refused, and `2em`
read the same before and after the size that decides it — and the inheritance
twice over, at the style and at the cascade, where a length comes down as the
distance the box above measured and a share as the share it was, weighed by
the font of the box that wears it. The breaker at the layout tree in four:
every gap widened by just what it asked; a gap wide enough to send the second
word to its own line; the two declaration orders each insisting on the
distance; and the inheriting 10px box spacing by the 20px the 40px paragraph
measured rather than 5px of its own font. Then one page through the binary,
where the same two words are written twice over: told forty pixels of
spacing, the second word's ink moves right with the gap that widened, with
the same ink counted overall, so the spacing moved the words about rather than
losing part of them. 1021 workspace tests, fmt clean.

**What this did not touch**: hyphenation keeps its waiting, and with it the
line-breaking rules that would give `word-break: keep-all` something to
suppress — a run of characters no space falls in, a CJK sentence say, rides
over the edge of the line it cannot fit. The block flow is untouched, and the
shaping this property was waiting on still has no word-spacing to be handed:
the distance is the breaker's own to add, on top of the space the font gives.

## [`e`](https://github.com/michielvgrootel/rustbrowser/commit/ef6b56094c20d5c15277e4b161c4c990be2fb200) — The word-break cut the word where the line ran out

`word-break` was the first name in the flow's not-here-yet note: the property
that says where lines may break within a word (§CSS-TEXT-3 §5.1), kept waiting
while the breaker knew a word only as a run between spaces, and had
`overflow-wrap`'s last-resort cut as its one way into a word. This is the entry
that gives the property its road: §5.1's four keywords, computed style and
answered where inline content is broken into lines — before `overflow-wrap` has
its say.

**The four keywords are §5.1's, the last of them the deprecated one.** `normal`
asks nothing of the breaker; `break-all` answers with a break opportunity
between every two characters; `keep-all` forbids breaking within words; and the
deprecated `break-word` has the same effect as `word-break: normal` and
`overflow-wrap: anywhere` together, whatever the sheet says of that property. A
value the grammar does not have is refused with the declaration rather than
taken for a neighbour — `anywhere` among them, `break-all` being this
property's value — and the property is inherited: a paragraph's cut words are
the words inside it.

**`word-break` answers before `overflow-wrap`.** `break-all` cuts a word that
merely does not fit what is left of *this* line, where `normal` would
have moved it whole to the next, and the deprecated keyword cuts even where
`overflow-wrap: break-word` written beside it would have moved the word whole.
`keep-all` forbids nothing the breaker did not already keep whole — it knows no
break opportunity inside a run between spaces but the cuts `overflow-wrap` and
`word-break` make — so the keyword is worn as `normal` until the line-breaking
rules that would give it something to suppress take a road.

**The cut is `overflow-wrap`'s cut, and the measurer hears it.** The word is
still one atom becoming two: `break_word` measures the prefixes of the word,
splices a head and a tail into the run where the whole word stood, and the head
never takes nothing — a box too narrow for any of the word gives it one letter
to a line, and it is what keeps the breaker moving when a line has no room at
all. §5.1's note that the effects of `word-break` are taken into
account when computing intrinsic sizes reaches the min-content width too: a box
that shrink-wraps its text under `break-all` may be as narrow as its widest
letter, exactly as `overflow-wrap: anywhere` lets one be, and `overflow-wrap:
break-word` stays out of sizing as it was.

Five tests: the parser's one reading the four keywords, the inheritance and
the refusals the grammar does not have; the breaker at the layout tree in three
— `break-all` cutting the word the line had no room for where `normal` moved it
whole, and the deprecated keyword cutting it with `overflow-wrap: break-word`
written beside it, a box that wraps its text shrinking to one letter to a line
under `break-all` where `normal` sized to the whole word, and `keep-all`
leaving the word riding over the edge of its box as `normal` would have it —
and one page through the binary, where the word is written twice over: left
alone it puts its ink past the right edge of its box and leaves the line below
empty, and told `break-all` the same letters stay inside the sixty pixels it
was given and go down instead of across — with the same ink counted overall, so
the cut moved the word about rather than losing part of it. 1012 workspace
tests, fmt clean.

**What this did not touch**: hyphenation keeps its waiting, and with it the
line-breaking rules §5.1's other half would give `keep-all` something to
suppress — a run of characters no space falls in, a CJK sentence say, rides
over the edge of the line it cannot fit, `keep-all`'s answer for it whether the
page asked or not. The block flow is untouched, and `word-spacing` keeps its
waiting, until the shaping it would travel to takes one.

## [`a`](https://github.com/michielvgrootel/rustbrowser/commit/aa8c8f5856b076456f7e1e447746d1e10aa58a7e) — The grid-template shorthand set the rows, the columns and the areas in one declaration

The entry above left the `grid-template` shorthand waiting — §7.4's value, the
one declaration that sets the row template, the column template and the named
areas together. A shorthand no sheet could write, so a page that meant to set
all three had to write the three longhands out. This is the entry that gives
the shorthand its road.

**The shorthand is §7.4's two sides of the one slash, and a lone `none`.** The
rows on one side, the columns on the other, and `none` for the template with no
tracks and no areas at all. A shorthand resets what it speaks for, so the
declaration puts the three longhands — the two templates and the areas — back
to their initial values before it wears the two sides it was given: the rows
side settles `grid-template-rows` and the names it wrote, the columns side
`grid-template-columns` and its names, and the areas are whatever the rows side
wore inline, `none` where it wore none. The one slash is found where no area
string, `[...]` name set or `fn(...)` run hides a `/`, and a value with no
slash or more than one, an empty side, a ragged area template or a term of no
shape the grammar has is refused with the declaration.

**The rows side wears §7.3's area strings among its terms.** A quoted string is
a row of the area template, kept with its case — §7.3's area names are
case-sensitive — and the terms beside it are the row track list, read the way
`grid-template-rows` reads it: track sizes, line names, `repeat()` and all. The
area strings are counted out into their areas' four edges the way
`grid-template-areas` counts them, and a rows side of area strings and nothing
else leaves the rows at `none`, the areas standing on their own the way §7.3
lets them. The columns side is a plain `<'grid-template-columns'>`, track list
or `subgrid`, with no area strings: areas are rows, and there is no axis for
them sideways.

**The shorthand writes the fields the longhands write.** So the delegate and
the flow walk read them unchanged: the areas reach the delegate as edges, and
an item placed by a bare area name stands on the area the shorthand wrote. The
`copy` door copies what the shorthand set — both templates with the names they
wrote, and the areas — so the CSS-wide keywords reach it, and `all:` reaches
the three longhands alone.

Three tests: the parser setting the two templates and the areas in one
declaration — a lone `none`, the two sides of the slash, the area strings' case
kept and an area counted out into its four edges — the rows side's other forms
(areas standing alone, `subgrid`, a line name riding with the rows), a
`grid-template` with no area strings resetting the areas, the `copy` door
answering the CSS-wide keywords, the refusals the grammar does not have, and
the layout placing an item in the area the shorthand wrote inline. 1007
workspace tests, fmt clean.

**What this did not touch**: the block flow is untouched, and `word-spacing`
keeps its waiting, until the shaping it would travel to takes one.

## [`f`](https://github.com/michielvgrootel/rustbrowser/commit/fc31c6f5914e9e508763154cb52a20bda906d86b) — the subgrid adopted the spanned tracks, the names and the gutters

The entry above left `subgrid` waiting still — the keyword that had kept its
waiting since the grid's tracks were first named, every entry since saying
so: a template that would inherit the tracks of its parent, waiting until
the shaping it would travel to took one. This is the entry that gives the
keyword its road: §Grid §9's subgrid adopts the spanned portion of its parent
grid in each axis it wears the keyword in, and the flow walk — where the
parent's template and the item's placement are both in hand — answers for
the adoption.

**The keyword is §7.2's value's fourth form and its own.** `none`, a
`<track-list>`, an `<auto-track-list>`, and `subgrid <line-name-list>?`:
the first three are a list of tracks, `none` being the empty one, and the
fourth is another — `GridTemplate::Subgrid` keeps the keyword with the
`<line-name-list>` §7.2's grammar makes part of its value, the names a track
list writes still travelling beside the list. A `<name-repeat>` —
`repeat(N, <line-names>+)`, "for adding line names to subgrids" — whose
count is the sheet's own number is counted out at parse, as a fixed
`repeat()` is counted out into tracks; its `auto-fill` form is refused,
§7.2.6.2 counting it out to the subgrid's own span, which no declaration has
a road to — the fill keywords' own reason, a second time. A value wearing
the keyword beside a track, or twice over, is refused with the declaration
rather than handed on to be quietly ignored.

**The flow walk counts the span out, and hands the adoption over.** Where a
grid container places an item that is itself a grid container wearing the
keyword, the item's area is counted out of its placement — numbers and names
alike, §7.3.2's `<name>-start`/`<name>-end` lines among them, §8.3.1's
conflict rules settling the two edges into an order, §9's clamping to the
parent's explicit grid — and the subgrid's style then wears the parent's
tracks over the span, term for term: a fixed track stays fixed, a share
stays a share, because the subgrid's free space is the spanned tracks' own
and the fractions divide the same over both. The subgrid's lines wear the
names the parent's lines wear beside the ones it writes locally, an area's
names following §9's own example: an edge inside the span lending its name
to the line it stands on, an edge outside it lending to the nearer end
"such that a named grid area exists", and an area the subgrid does not
overlap lending nothing. The gutters a `normal` leaves unanswered are the
parent's — `gap` keeps the word as it was written until the parent is in
scope to read it against — and a subgrid of a subgrid reads its parent's
answer the same way a sheet's template would have been read, the chain
running as far as the placements reach.

**The keyword that reaches the delegate untouched keeps the initial
value.** No parent grid, an auto-placed start line, a parent counting its
tracks when the grid sizes them: each is §7.2's own answer for a grid with
no parent to answer to — `none`, and a standalone grid — and the delegate,
which knows no subgrid at all, is handed none.

Eight tests: the parser keeping the keyword as the sheet wrote it — alone,
with its `<line-name-list>`, an empty set, an integer `<name-repeat>` counted
out — and refusing the shapes the grammar does not have; seven laying out:
two 100px tracks adopted of three, the subgrid's item standing on a line the
parent's template wore by name; the parent's 20px gutter worn by a subgrid
that writes none, and a subgrid that writes its own worn as written, the
drift it leaves written down as the boundary it is; the keyword under a
block parent keeping `none`; rows adopted on the block axis; and the subgrid
of a subgrid adopting the track its parent adopted, not the sheet's. 1004
workspace tests, fmt clean.

**What this did not touch**: §9 asks more of a subgrid than the adoption,
and each piece of it keeps its waiting, written down where it lands: the
gutters a subgrid writes that differ from the parent's are worn as written
rather than center-aligned by the difference-as-margin arithmetic; §9's
no-implicit-track clamping of the subgrid's own items is the delegate's
implicit tracks rather than the clamping; the names an area wears are
inherited one level deep, from the grid that declared them; and the subgrid's
content sizes the parent's tracks as the one item it is, not as §9's
hypothetical items the section's track sizing reads. The block flow is
untouched, and `word-spacing` keeps its waiting, until the shaping it would
travel to takes one. The `grid-template` shorthand (§7.4), which sets areas,
rows and columns in one declaration, keeps its waiting too.

## [`0`](https://github.com/michielvgrootel/rustbrowser/commit/0eaaa245f5771d4beac4731618654749c6381263) — auto-fill and auto-fit travelled as the repetitions they are

The entry above left its waiting standing in the one place it was waiting for:
`auto-fill` and `auto-fit` were the repeat's other form, and the parser
refused them whole — those repetitions are counted from the container's own
size, which a declaration has no road to, so a grid written with a fill
keyword fell back to no template at all. The count is the container's own,
and nothing here can count it out — but the term itself need not be lost:
this is the entry that gives the fill keywords their road.

**The term travels unexpanded.** §Grid §7.2.3.2's repetition is kept as the
repeat the sheet wrote it — the fill keyword, and the `<fixed-size>` inner
list §7.2.3.1's `<auto-repeat>` asks for — and the delegate counts the
repetitions from the container's own size when it sizes the grid: the largest
possible positive integer that does not cause the grid to overflow its
content box taking gap into account, one if any number of repetitions would
overflow, and — where the axis has no definite size and a definite minimum —
the smallest that fulfils that minimum. `auto-fit` behaves as `auto-fill`,
except that after item placement the repetitions no item lands in collapse to
nothing, gutters and all. The engine settles nothing the grid would settle
differently: the term is the sheet's own, and the counting is the grid's.

**§7.2.3.1's rules travel with the term.** At most one auto-repetition in a
list, and every track in it a `<fixed-size>`, §7.2's `<auto-track-list>`
holding nothing else — so a template that breaks either rule is refused with
the declaration rather than handed on to be quietly ignored: a share, an
`auto`, an intrinsic keyword, a `minmax()` a share stands at the wrong end
of. The notation's own refusals travel too — it cannot be nested, and a name
set inside the repetition is refused as it is inside a counted-out one, the
lines inside wearing none the count not being known here — and a fixed term
beside one is fine, `<fixed-repeat>` and `<fixed-size>` tracks alike: a name
set before the repetition names the line it starts at, and the template's
names keep their one-set-per-line shape, the repetition taking the one set
its own term is written for. The keyword is the keyword whatever its case,
as every keyword here is.

Three tests lay out: three 100px repetitions are counted in 350px and the
third stands 100px wide, empty as it is kept — a fourth repetition would
overflow, and had the count come out two the item would sit in an implicit
track as wide as its empty content; `auto-fit` collapses the second of the
three so the third's item stands at 100px and not at the 200px its column
number would put it; and rows are counted from the container's own height,
the third standing as tall as a counted row. The parser's test grows with
them: the fill repetitions keep the shape the sheet wrote them in — both
keywords, either case, a floor and a share, an inner list of more than one
track, a name set before the repetition — and the refusals gain the shapes
§7.2.3.1 does not have: a track that is not a fixed size at either end, a
second repetition, an unfixed fixed-repeat beside one, no comma, an empty
inner list, a nested `repeat()`, a name set inside. 996 workspace tests, fmt
clean.

**What this did not touch**: `subgrid` keeps its waiting, the block flow is
untouched, and `word-spacing` keeps its waiting, until the shaping it would
travel to takes one. The `grid-template` shorthand (§7.4), which sets areas,
rows and columns in one declaration, keeps its waiting too.

## [`a`](https://github.com/michielvgrootel/rustbrowser/commit/abccb71d6adf605eb2c76652ffc498c9ab24e0f8) — A grid template drew its named areas, and the item stood on one by name

The entry above left its waiting standing in the one place it was waiting for:
`grid-template-areas` was a property no sheet read, so a named area had no
edge to resolve to and `grid-area: main` was a line name like any other until
an area wore the name. The zero a lone name travels as — the shape the
delegate reads an area's edge with — was left ready for exactly this, and this
is the entry that gives areas to resolve to.

**The template's strings are read into cells.** §Grid §7.3's grammar is
`none | <string>+`: a row is created for every separate string listed, and a
column for each cell in it. Every string tokenizes §7.3's way — a run of
ident code points a named cell wearing that name, a run of one or more `.` a
null cell, whitespace nothing, and any other character a trash token that
makes the declaration invalid — and all strings must define the same number
of cells, at least one, or the declaration is invalid. The strings' case is
the area names' case, so the strings are read from the value as written and
only the `none` keyword from the lowered form; and §7.3's names are wider
than `<ident>` syntax — `1st` is a cell like any other, the section's own
note giving it. Escapes are no part of an area name here: the engine's
strings carry no escape sequences to carry, so a `\` is a trash token like
any other.

**One name, one area, one rectangle.** The cells of one name — within and
between rows — are a single named grid area, and §7.3 asks that they fill a
single filled-in rectangle: a name whose cells are non-rectangular or
disconnected is refused with the declaration. What is kept is each area's
four edges as grid lines, §3.1's numbering from one, counted out at parse
time the way a `repeat()` is counted out into tracks, with the template's own
size counted beside them: a `.` cell wears no name but still makes a row or
column, so the size is kept rather than derived from the areas, which is what
keeps a template of nothing but `.` cells from answering for no grid at all.

**The areas reach the delegate as edges.** The adapter carries them to the
delegate's `grid_template_areas` for a grid container alone, as it carries
the tracks and their names, and the delegate reads them where a name is
answered: a lone name resolves to the edge of the area wearing it — the
`main-start` edge for a start edge, `main-end` for an end — and §7.3.2's
implicitly-assigned line names, which behave like any other line name but
appear in no template's value, resolve to the same edges. The engine settles
nothing the grid would settle differently: the edges are the cells counted
out, and which line of a name a placement takes stays the delegate's. The
`revert` door copies the areas with the property that wrote them, and `all:`
reaches them through it.

Two tests lay out: an item placed with `grid-area: main` stands on the area
the template gives it — the second row and second column, stretched to the
area, where document order would have left it in the first cell — and an item
placed with `main-start` and `main-end` stands on the area's own four edges,
named. The parser's test grows with them: the areas keep the edges the sheet
wrote and the size the template counts, and the refusals gain rows of
different lengths, a string with no cell, terms that are not strings, a trash
token, a name whose cells do not fill one rectangle, and a string whose quote
never closes. 992 workspace tests, fmt clean.

**What this did not touch**: `auto-fill` and `auto-fit` keep their waiting —
those repetitions are counted by the delegate at layout time, from the
container's own size — `subgrid` keeps its waiting, the block flow is
untouched, and `word-spacing` keeps its waiting, until the shaping it would
travel to takes one. The `grid-template` shorthand (§7.4), which sets areas,
rows and columns in one declaration, keeps its waiting too.

## [`5`](https://github.com/michielvgrootel/rustbrowser/commit/5c93269d88eb39c228befbb7da68b1fb50e125d7) — A grid template named its lines, and the item stood on one by name

The entry above left the refusal it named standing: named lines — `[name]` in
a template, a bare ident in a placement — were still refused whole, so a sheet
that wrote `[first] 60px [last]` got no template at all, and the item that
named a line stood where the document order put it. The tracks entry had
refused the named-line syntax with `repeat()` and the fill keywords, the
placement entry had refused a name with the template's, and the repetition
entry had left both refusals standing. This is the entry that gives the names
their road.

**The template keeps its line names beside its tracks.** §Grid §7.2's
`<track-list>` admits `[ <custom-ident>* ]` sets — `<line-names>`, the grammar
calls them — before each track and after the last, naming the seams between
tracks rather than the tracks themselves: `[first] 60px [middle] 90px [last]`
writes three names for the three lines a two-track template has. The names
travel as one set per grid line — the set before a track naming the line its
track starts at, the trailing set the line after the last — kept as the sheet
wrote them, and the delegate is where a name is answered: it counts the lines
wearing a name at placement time, the same late answer a line number's end
gets. A set may wear more than one name, and `[]` is a set that names nothing;
a template that names no line carries no names at all. The terms are split on
whitespace as they always were, with a `[...]` set kept in one piece the way a
`fn(...)` run is — a name set is one term of the list the way a function is.

**§8.3's `<grid-line>` is read whole now.** A lone name is the first line
wearing it — §8.3 reads a lone `<custom-ident>` as the integer one written
beside it — a name beside an integer is the nth of them, in either order, and a
negative integer counts back from the end of the explicit grid as a plain
number does; a `span` may be counted to the nth named line, the integer
defaulting to one. §8.3 excludes `span` and `auto` from the `<custom-ident>`
every one of its productions wears, and the engine keeps the rest of its own
keywords out of the names too: `none`, the template's word for no tracks, and
the CSS-wide keywords are no names here. §8.4's shorthands answer for names
the way they answer for numbers: an omitted end repeats a lone name —
`grid-column: main` stands both edges on the line `main` names — and
`grid-area` fills all four with a name alone.

**The names reach the delegate as names.** The adapter carries the two
templates' name sets to the delegate's `grid_template_column_names` and
`grid_template_row_names` for a grid container alone, as it carries the
tracks, and the four placement edges travel as the delegate's `NamedLine` and
`NamedSpan`. A lone name travels as the delegate's zero — its reading of a name
with no number beside it, the first line wearing it — which is also the shape
the delegate resolves a named area's edge with, so the road
`grid-template-areas` will need is already open. The `revert` door copies the
names with the templates that wear them, and `all:` reaches them through the
two template properties.

Two tests lay out: an item placed on a named line stands on it — the second
column, where document order would have left it in the first — and an item
placed between two named edges covers the tracks between, the middle line's
name no more a wall than it is in a grid that names nothing. The parser's test
grows with them: the names join the kept tracks and the named placements the
kept lines, and the refusals lose `grid-row: main` and `grid-area: a`, which
became valid, and gain two name sets where the grammar has one, an unclosed
set, names without a track, a name wearing a keyword and a name set inside
`repeat()` — the repetition's sets being positional across its repetitions,
the last of one collapsing with the first of the next, a shape the engine's
counted-out form does not carry. 989 workspace tests, fmt clean.

**What this did not touch**: `grid-template-areas` remains a property no sheet
reads, so a named area has no edge to resolve to — `grid-area: main` is a line
name like any other until an area wears the name, and the zero that travels
for a lone name is ready for it when it comes. `auto-fill` and `auto-fit` keep
their waiting, `subgrid` keeps its waiting, the block flow is untouched, and
`word-spacing` keeps its waiting, until the shaping it would travel to takes
one.

## [`4`](https://github.com/michielvgrootel/rustbrowser/commit/49136b5f4f09203f927520176a182f106aee4e4a) — A grid template repeated its tracks, and the repetition had no road

The entry that named the grid's tracks refused `repeat()` whole rather than
implemented by halves — the two fill keywords among them want the container's
own size to count tracks from, which a declaration has no road to — and the
entry above left that refusal standing: a named line refused "as `repeat()` is
in a template". So a sheet that wrote `repeat(2, 1fr)` got no tracks at all:
the declaration was refused whole, and the template left the grid with nothing
to place into. This is the entry that takes the fixed count — the one face of
§7.2.3 a declaration can answer for — and counts it out into the tracks it
names.

**The fixed count is counted out at parse time.** §Grid §7.2.3's `repeat()`
with a written count — the `<track-repeat>` the grammar calls it,
`repeat( [ <integer [1,∞]> ] , <track-list> )` — is now read by
`grid-template-columns` and `grid-template-rows`: the count the sheet wrote,
over the same `<track-size>`s the parser already reads for every other term, so
the repetition arrives at the delegate as the tracks it names —
`repeat(2, 60px 90px)` hands over the four tracks `60px 90px 60px 90px` writes.
The expansion is exact — the count is the sheet's own number, and nothing in
the repetition waits on the grid: a percentage and a share stay the terms they
are, and the adapter answers them where it always has.

**The fill keywords keep their waiting, and the refusals come with the
notation.** `auto-fill` and `auto-fit` count tracks from the container's own
size — the largest repetitions that do not overflow the content box, `gap`
taken into account — which a declaration has no road to, and they stay refused
whole, as the tracks entry said they would. §7.2.3's own refusals join them:
the count is `<integer [1,∞]>`, so zero and a negative count are no count; the
notation "can't be nested", so a `repeat()` inside another is refused; and a
repetition is counted out into tracks here, so a count past the engine's own
bound — ten thousand tracks, where the grammar admits any `<integer [1,∞]>` —
is refused rather than asked for. A share inside a repetition stays a share:
the expansion counts tracks out, it does not fold the fractions.

Two tests lay out: a repeated template counts its tracks out — `repeat(2,
60px 90px)` stands its three items in four tracks, the second copy after the
first — and a repeated share answers for the leftover space, two `1fr` tracks
splitting a 400px container in half as `1fr 1fr` would. The parser's test grows
with them: `repeat(2, 1fr)` and `repeat(2, 60px 90px)` join the kept tracks,
and the refusals gain `repeat(auto-fill, 1fr)`, `repeat(auto-fit, 100px)`,
`repeat(0, 1fr)`, `repeat(-1, 60px)`, a count past the engine's bound,
`repeat(2)` with one argument and a nested `repeat()`. 987 workspace tests, fmt
clean.

**What this did not touch**: `auto-fill` and `auto-fit` keep their waiting,
until something gives a declaration a road to the container's own size — and
then §7.2.3 bars them from intrinsic and flexible sizes even there. Named lines
and `grid-template-areas` keep the refusal the entry above left standing: a
`[name]` in a template is still refused at the declaration, so a counted-out
track has no name to be placed by. `subgrid` keeps its waiting, the block flow
is untouched, and `word-spacing` keeps its waiting, until the shaping it would
travel to takes one.

## [`c`](https://github.com/michielvgrootel/rustbrowser/commit/cf7164fad6bb6687369462915a6bb999af0d0d00) — A grid item named its lines, and the delegate had never been told where it stood

The entry that named the grid's tracks left the placement side of §Grid out of it, and said so:
`grid-row`, `grid-column`, `grid-area` and `grid-auto-flow` were properties no sheet here read,
dropped at the cascade, so every item stood where the document order put it — the first track
across, then the next — whatever line it named. A grid could be templated and could be gapped and
could not place: the item that named the second column stood in the first, the item that spanned
two tracks covered one, and every grid flowed down its rows because no sheet had a word to turn
the flow. This is the entry that gives the placement its road.

**The four longhands are parsed into a line, and kept as the sheet wrote it.** §Grid §8.3's
`<grid-line>` — `auto`, a line number, or `span <integer>` — is now read by `grid-row-start`,
`grid-row-end`, `grid-column-start` and `grid-column-end` into `GridLine`, and the value is kept
in the shape the sheet wrote it in, because a line number counts the grid's lines and only the
grid, at placement time, knows how many there are: a negative one counts back from the end of the
explicit grid, which a declaration has no road to answer for. Two refusals the grammar itself
gives — line zero is no line, §Grid §3.1 numbering lines from one, and a span of less than one
track is no span — and one the engine does: a named line is refused whole, as `repeat()` is in a
template, this engine having no lines to name.

**The three shorthands expand the way §Grid §8.4 says.** `grid-row` and `grid-column` take one or
two `<grid-line>`s across the slash, the omitted side `auto`; `grid-area` resolves row-start,
column-start, row-end, column-end — counter-clockwise, and not the way `margin` runs — a side the
value does not reach being `auto`, the one value that fills all four being a name and refused.
`grid-auto-flow` reads `[ row | column ] || dense` into `GridAutoFlow`, a bare `dense` flowing
along rows, the axis the algorithm starts on.

**The adapter hands the edges to the delegate, a grid container alone.** The four edges travel as
the delegate's `grid_row` and `grid_column` placements and the flow as its `grid_auto_flow`; a
flex item that carries a placement is ignored by the flex algorithm exactly as the delegate ignores
it, and a flex container that carries a flow gets the initial value handed over, as it does a
template. The `revert` door copies what the shorthands set, and `all:` reaches the four longhands;
the initial values are `auto` and `row`, so a box that never writes a line stands where the
algorithm puts it, as it always has.

Seven tests. One at the parse insists the sheet's lines are kept — `2 / 4`, `-1`, `span 2`, the
four-value `grid-area` and its two-value and one-value forms among them — and refuses line zero, a
span of less than one track, a named line, a third slash and a flow of no keyword the grammar has.
Six lay out: an item placed on a line stands where the line puts it; an item placed out of order
keeps its place while the item after it takes the first empty cell; a span covers both tracks; a
negative line counts back from the end; `grid-auto-flow: column` fills columns in turn; and a flex
item carrying a placement is packed in document order. 985 workspace tests, fmt clean.

**What this did not touch**: a named line is still refused at the declaration — `[name]` in a
template or a bare ident — and `grid-template-areas` remains a property no sheet reads, so a named
area has no edge to resolve to and `grid-area: a` is a refusal, not a placement. `subgrid` keeps
its waiting, the block flow is untouched, and `word-spacing` keeps its waiting, until the shaping
it would travel to takes one.

## [`9`](https://github.com/michielvgrootel/rustbrowser/commit/9bd08e6892e75d868cedab64d3f2e949f29a1304) — A grid named its tracks, and the delegate had never been told of one

The entry above gave a flex or grid container its layout and left the grid's own vocabulary out of
it: the adapter carried the container's `display`, direction, wrap, gap and alignment to the
delegate, and the grid's template was not among them — because `grid-template-columns` and
`grid-template-rows` were properties no sheet here read at all. A grid could be declared and could
be laid out, and between the two there were no tracks to place into, so every item stacked down one
implicit column: a stack of blocks wearing a grid's name. §Grid §7.2's template was the one thing a
`display: grid` was for and the engine had no word for. This is the entry that gives it one.

**The two properties are parsed into a track list.** `grid-template-columns` and
`grid-template-rows` now read §Grid §7.2's `<track-list>` into `Vec<GridTrack>`, each entry a single
term or a `minmax(a, b)` pair, and the terms are the ones the grammar gives: `<length>`,
`<percentage>`, `auto`, `min-content`, `max-content`, `Nfr` and `minmax()`. The value is kept in
the shape the sheet wrote it in — the bargain every other length in this file strikes — because a
percentage has no reference until the grid is laid out and a share has nothing to be a share of
until the leftover space is known; the adapter is where both are answered, with the font and the
viewport in scope, exactly as [`lpa`] and [`dim`] answer them for a minimum and a width.

**A share answers for a ceiling and for nothing else.** §Grid §7.2.1 admits `<flex [0,∞]>` as a
track's share and implies `minmax(auto, <flex>)` wherever one stands outside a `minmax()`, so
`GridSizing::Fr` is a maximum in the type and a `minmax`'s floor is answered `auto` where a share
stands — the track keeps the minimum the content gives it and the share is spent on what it can
spend on. Every other term is its own floor and its own ceiling, which is what a `<track-size>` on
its own means, and the adapter turns one list entry into the min/max pair the delegate sizes each
track from. A negative share is refused: §7.2.1 admits `<flex [0,∞]>` and no more, so a negative
one has no reading here, where `0fr` is kept — a share of nothing is a different answer from a term
the grammar does not have.

**Only a grid container hands a template over.** The adapter reads the two lists into the
delegate's style only for a container whose `display` says `grid`, so a flex container that
happens to carry one gets none handed over, as the delegate would ignore it. What is refused rather
than approximated is `repeat()`, the named-line syntax and `auto-fill`/`auto-fit`: each asks the
grid to invent tracks rather than name them, and a grid written with one falls back to no template
rather than to a template that lies about the tracks it has. The `gap` the entry above settled now
parts a grid's tracks as readily as it parts a flex line's items.

Eight tests. Seven lay out: two columns are placed into, `fr` shares split a container's leftover
space in the proportion written, `minmax` floors and caps one track, the row template sets the
height of a track, a grid with more items than rows wraps them into implicit ones, a grid's `gap`
leaves space between the tracks, and a flex container carrying a template ignores it. The eighth
insists the parser keeps the tracks the sheet wrote — `60px 90px`, `1fr 3fr`, `auto min-content
max-content`, `50%`, `minmax(50px, 1fr) 100px`, `0fr` among them — and refuses `repeat(2, 1fr)`,
`auto-fill`, `auto-fit`, `-1fr`, a `minmax` with one argument and a term of no shape the grammar
has. 978 workspace tests, fmt clean.

**What this did not touch**: the placement side of §Grid is untouched — `grid-column`, `grid-row`,
`grid-area` and `grid-auto-flow` are still properties no sheet reads, so items flow into the tracks
in document order rather than where a line name would put them, and a grid is placed by its
template and nothing else. `repeat()` is refused whole rather than implemented by halves: the two
fill keywords among them want the container's own size to count tracks from, which a declaration
has no road to, so a fixed count would be the one form of a grammar the parser stops halfway
through. Two more the type cannot say yet: `subgrid`, a template that would inherit the tracks of
its parent, and a named line, which is a name on a track rather than a size of one. The block flow
is untouched, and `word-spacing` keeps its waiting, until the shaping it would travel to takes one.

## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/81ec410b84d8495a9c8f5bf2f01a42c051be260f) — The delegate placed a flex or grid container's items, where the block flow stacked them

The entry that cut the clip left the `gap` waiting — until taffy reached the containers a `gap`
would part. The engine could name a flex or grid container but not lay one out: the `delegated`
flag and the `FlexOrGrid` kind were carried through the tree, and the flow said in as many words
that such a container keeps its own vocabulary and is handed to `crate::taffy` — but nothing was
handed, and the children stacked as plain blocks. A flex row came out a column of blocks;
`justify-content`, `align-items` and `gap` had nothing to act on; and the two flex tests that
existed pulled their items together with a negative margin, faking a line the layout never made.
This is the entry that gives the container its layout.

**A container that says `flex` or `grid` hands its children to the delegate.** `flex_children`
builds a taffy tree out of them — each child's computed style translated by the new `taffy`
adapter, which carries the container's `display` (flex or grid), its direction, its wrap, its gap,
its alignment and its `box-sizing`, the items sorted by `order` the way the engine sorts any
stacking run, taffy 0.16 placing items in the order it is given them — runs it, and puts every
item where the delegate put it. §Flexbox §4 gives each contiguous run of text the anonymous block
item the block path would have wrapped it in, so a text run is an item too; §Flexbox §2.1 roots
every item as a formatting context of its own, so a flex item runs its own block flow inside and
its margins do not collapse through the container; and an out-of-flow child waits at the content
box, out of the delegate's sight, as the block path leaves it. The `gap` the parser had been
settling now reaches one and spaces the items.

A delegate sizes the root it is given from the style it is given, and a flex or grid root is
content-sized unless the style says otherwise — so the free space `justify-content` distributes,
the auto margins eat and `align-content` packs had nothing to move, and `align-items` had no line
height to stretch an item across. The container's resolved box is now handed to the delegate as
its root's size: the width the engine settled for it, in the box-sizing the container wears, and
a definite height the same road. The main size gives the line its axis to justify within; the
cross size gives `align-items` the height a stretched item is measured against.

`min-width` and `min-height` now begin where §10.4 and §10.7 begin them, at `auto`, rather than
at a zero length. A delegated sizing reads the two apart — `auto` a box not held to a floor of
its own — which keeps a flex item at its automatic minimum size, its content, where a zero floor
would have clamped it; and the block path clamps `auto` to the zero it clamps the length to, so
nothing below the delegate feels the change.

Nine tests went in. A flex row lays its items out in a line; `justify-content` centers a row and
`align-items` centers an item across it, the two the container's size above was written against;
a flex column stacks its items down; `gap` spaces the items; a wrapping row breaks onto a second
line; a text run is a flex item too; a flex item runs its own block flow inside; and an absolute
child of a flex container waits at its content box. Two older tests were rewritten onto the real
layout: the flex item with the larger `order` takes the click, and a flex item stacks on its
`z-index` alone. 970 workspace tests, fmt clean.

**What this did not touch**: the block flow is untouched — a container that does not say `flex` or
`grid` still stacks its children as it always did, and nothing below the delegate feels the
`min-width` change. `word-spacing` keeps its waiting, until the shaping it would travel to takes
one.

## [`5`](https://github.com/michielvgrootel/rustbrowser/commit/5fbe0f5) — The clip cut the transformed group where its contents were written, not where its sheet lands

The entry that gave the click its plane left the clip and the transform to meet on their own, and
said so: a transformed group inside a clipping ancestor still escaped that clip in the raster —
the clip cut the group's contents in the group's own space, and the warped sheet then landed
without being cut again — and the hit walk mirrored the painter, so the click and the ink agreed
on the gap. This is the entry that lets them meet.

**A clip is a statement about the ground.** The clip above a group speaks of the ground the group
composites back into, not of the plane the group was drawn in, so the painter no longer cuts the
sheet before the warp — which cut the plane where the plane was, lost the ink the warp carried
back inside the clip, and let the landed sheet out past the clip's far side — but holds the clips
in force aside while the group is drawn into its scratch buffer, and tests each destination pixel
against them as the sheet warps back: the clip read against the pixel it lands on, the ink's own
address on the page, and not the plane point the sample is taken from. A page that never opened a
clip above a plane pays one test that the stack is empty rather than a clip lookup per pixel,
which is most of them. The clip below a plane — the port of the box that wears it — is pushed
inside the plane's scope and keeps cutting in the plane's own space, as it always did.

The hit walk reads the same cut in the same order. The accumulated clip is read against the
incoming page-space point before the plane is walked back, because a plane carries its sheet to
wherever the matrix puts it, and the clips above cut the warped sheet where it lands — reading
them after the walk-back would ask them to bound the plane in its own space, where the sheet
never lands. A box that wears a plane reads the clips itself and does not pass them down: inside
the plane their numbers would measure the wrong space, and the children below are cut by the port
of the box that wears the plane, if it wears one. The descent gate is untouched: it still lets a
transformed child through untested, for a child's `painted` union is in layout's space and says
nothing about where the plane lands it, and the box below decides, as it decides for every clip.
The click and the ink cannot disagree about what a clip covers, on either side of a plane.

Four tests, two on each side of the mirror. The painter's: the clip above a plane cuts the landed
sheet — the piece inside stays, the far side of the clip stays empty where the sheet alone would
have covered it, and nothing comes back on the far side of the clip, where cutting the plane
before the carry would have left ink — and a clip above two nested planes holds no ink the warps
carry back inside it. The hit walk's: the port cuts a transformed child where the sheet lands, the
clipper's own background answering where the sheet no longer reaches; and a transformed child
answers only where its sheet survives the port, straddling the port's edge. All four fail on the
mutation they were written against — the two behavior changes copied back to their pre-fix state,
and across the whole workspace exactly these four fail and no others — which is the only reason to
trust them. 960 workspace tests, fmt clean.

**What this did not touch**: the z axis and the 3-D transform functions stay refused; the queue's
other two lengths keep their waiting — `gap` until taffy reaches the containers a `gap` would
part, and `word-spacing` until the shaping it would travel to takes one.

## [`5`](https://github.com/michielvgrootel/rustbrowser/commit/53e6dfd) — The click answered to the rect where layout left the box, not to the plane that carries its ink

The entry that gave `transform-origin` its reader left the click for later, and said so: the
paint had a plane to draw into, and the pointer had no way to ask for one. A link translated
forty pixels to the right could be clicked where its ink no longer was — the click reading the
rect layout left behind — and the ground its ink had moved to was dead air that still answered
to the pointer. This is the entry that gives the click its plane.

**One number, two readers.** The fold that measured a matrix against its origin lived in the
painter; it now lives on the box, as [`LayoutBox::plane`] — the style's `transform` folded
against its `transform-origin`, the same arithmetic as before and, what matters more, the one
reading of a box's transform instead of two. The painter pushes it as `PushTransform` exactly
where it pushed its own, and the hit walk opens with it: the click is walked back through the
plane into the box's own space, by the inverse the raster's warp reads in reverse, before any
rect is read — the origin folded in, the planes of every box above accumulated one inside the
other the way the painter folds them, and a box with no plane measured from exactly where layout
left it. A plane with no area — `scale(0)` and its kin — drops the box and everything below it,
the group the painter drops. The descent gate, which follows a child's `painted` union, lets a
transformed child through untested: the union is in layout's space and says nothing about where
the plane lands it, so the box below decides, as it decides for every clip. Clips ride with
their numbers as they stand, because the painter tests a clip in whatever scope it was pushed
into — a transformed box's contents are cut in the box's own space — and the hit reads the same
numbers the same way, so the click and the ink cannot disagree about what a clip covers.

Eight tests. Seven build the box tree by hand and click it: the translated box answering at
thirty on and not at its rect; `scale(2)` from the written corner and from the default middle,
the far corner the one place the two origins disagree; the quarter turn walked back through its
slant; the plane with no area answering to nothing, child included; nested planes accumulating
the way the warp composites back; a child with no plane of its own riding its parent's; and the
port travelling with the plane that wears it, cutting the child where the ink is cut. The
eighth walks a whole page: a link under `translate(40px, 10px)` answering a click at forty-two
and twelve, its `href` at the pointer, and the rect it used to sit in falling to the paragraph
instead.

Three ways this could have been left half-mended, each caught: the point walked forward through
the plane instead of back, the descent gate holding transformed children to their untransformed
`painted`, and the area check reading the wrong way. All were caught by the intended tests and
all undone by copying the files back. 956 workspace tests, fmt clean.

**What this did not touch**: a transformed group inside a clipping ancestor still escapes that
clip in the raster — the clip cuts the group's contents in the group's own space, and the warped
sheet then lands without being cut again — and the hit walk mirrors the painter, so the click
and the ink agree on the gap until the raster closes it; the z axis and the 3-D transform
functions stay refused; and the queue's other two lengths keep their waiting: `gap` until taffy
reaches the containers a `gap` would part, and `word-spacing` until the shaping it would travel
to takes one.

## [`e`](https://github.com/michielvgrootel/rustbrowser/commit/ec0efaa) — A page's `transform-origin` was worn as the default, and every box that wrote its own turned about the middle

The entry that gave a `transform`'s matrix its reader left two things for later: the click, which
still answers to the untransformed rect, and the origin the matrix is measured from. The walk folded
the default alone in — the middle of the border box — and `transform-origin` was a property no sheet
here reads: a page that wrote its own origin, `0 0` to grow a box from its corner, `100% 0` to pin
its right edge, a negative distance to turn about a point outside the box, wore the default instead,
and the paint disagreed with every browser showing it. This is the entry that gives the origin its
reader.

**The value is the `<position>` it is computed as.** The spec's own computed-value note for
`transform-origin` is "see background-position" (§CSS-TRANSFORM-1 §5), and the grammar is the one
`<position>` already is: keywords, lengths, percentages, `calc()`, a distance beside the side
keyword it belongs to, and a lone value with the second assumed to be `center`. It travels as the
same [`ObjectPosition`] the pictures' positions travel in, is carried on the style beside the matrix
it is measured from, and the fold takes the point the page named — an offset from the top-left
corner of the box, a percentage a share of the box's own width or height, which is
[`PositionAxis::place`] answered with the box's own dimension as the span and nothing drawn inside
it, and an `em` weighed by the box's own font at the fold, the same late measurement the pictures
take. One thing differs in what is allowed: an origin may sit outside its box on either side, so a
distance here may be negative where a picture's may not. The initial value is the middle of the box
on both axes — the same place the fold has always gone — so a box that never writes the property is
measured from exactly where it was before.

Five tests. The parser's insists the value lands where CSS puts it — two distances across then
down, one value with its second `center`, `right 10px bottom` the far corner ten in, `-10px 125%`
allowed past both edges, `2em` measured by a 20px font, `0 0` and `50% 50%` — and refuses two
values for one axis and a third value beside them. The painter's measures the plane: `0 0` grows
the box from its top-left corner, `100%` across is the box's own right edge and not the containing
block's, `2em` is 32px of the default 16px font, and one test walks a whole page to pixels and
insists the ink lands where the written origin puts it. The middle's own test — the default — is
untouched and still passes.

Four ways this could have been left half-mended, each caught: the fold keeping the middle, the two
axes reading each other's origin, the box's font never reaching the fold, and the parser refusing
negatives. All were caught by the intended tests and all undone by copying the files back. 948
workspace tests, fmt clean.

**What this did not touch**: the grammar's third value is a z axis this engine has no reader for,
and is refused along with the 3-D transform functions it would belong to; and the click still
answers to the untransformed rect — hit testing reads the box where layout put it, not where its
plane lands it, origin and all. That is the next entry's work, when it comes. The queue's other two
lengths keep their waiting: `gap` until taffy reaches the containers a `gap` would part, and
`word-spacing` until the shaping it would travel to takes one.

## [`b`](https://github.com/michielvgrootel/rustbrowser/commit/b11fba1) — A `<frameset>` was inserted into the detached body, and every frameset document lost it

The entry below told the prologue's half of the frameset story; this is the road's own. A
`<frameset>` after `</head>` arrives through the body — the prologue's `after head` arm conjures
one — and `frameset_start` finds it holding nothing but whitespace and detaches it from the tree,
which is what the spec asks: remove the body from its parent, pop back to the root element, insert
the frameset. The detaching was where the parser lost its way. The body left the tree but stayed
on the stack of open elements, still the current node, and `insert_element` put the frameset into
it as though it were still somewhere: a frameset document built its frameset, its frames and all
inside a body no longer connected to anything, and the serialization, walking the tree from the
root, never saw it. No parse error was raised — the frameset was inserted, the mode switched, the
document ended — and the page rendered without its frames and without a word of error.

**The body leaves the stack as well as the tree.** `body` is no longer a stop on the way down the
stack: `pop_until` pops it, the detach removes it from the tree, and the frameset is inserted
under `<html>`, which is where the spec's rule for a frameset in the body puts it — "while the
current node is not the root html element, pop the current node off the stack of open elements.
Insert an HTML element for the token." The whitespace check stays, though the frameset-ok flag has
already done the guarding: any body holding real content would have cleared the flag before this
point. The mode switch to `in frameset` is untouched, and the frames and nested framesets that
follow land inside the frameset as before.

One test, two documents: the same frameset page written out in full — doctype, `<html>`, `<head>`,
title and all — and written without any of the implied tags, both insisting the result is `<html>`
with its head and its frameset and no body at all.

Two ways this could have been left half-mended, each caught: the body put back as a stop on the
way down the stack — the old behaviour, the frameset vanishing without a word — and the detaching
taken out, which would have left an empty body beside the frameset. Both were caught by the
intended test and undone by copying the files back. 943 workspace tests, fmt clean.

**What this did not touch**: the frameset modes remain the minimal ones the file's header promises
— `in frameset` knows its frames and nested framesets and refuses the rest with an error, and the
mode the parser ends in after `</frameset>` is settled by the codebase's own check rather than the
spec's. The queue's other two lengths keep their waiting: `gap` until taffy reaches the containers
a `gap` would part, and `word-spacing` until the shaping it would travel to takes one.

## [`b`](https://github.com/michielvgrootel/rustbrowser/commit/b18c38a) — The prologue modes reprocessed the very tags they open, and every written-out page paid for it

The two `dead_code` warnings left standing in the tree builder were the thread this was pulled:
the states the spec does not name — a `before frameset` insertion mode the tree-construction spec
does not have, and a select scope it does not define — were removed, and the test written to pin
the frameset road was what found them. The first is this entry. The tree builder's prologue —
`initial`/`before html`, `before head`, `after head` — conjures the structure a document is missing
and then reprocesses the token that prompted them; that is right for every tag the prologue does
not own, and wrong for the three it does: an `<html>` start tag *is* the document element, a
`<head>` start tag opens the head, and a `<body>` after `</head>` opens the body.

**The prologue consumes its own.** Reprocessed, each of the three went through `in head`'s
anything-else door — close the head, `after head`, conjure the body, `in body` — where the parser
refused it as a nested structural tag. A well-formed `<html><head></head><body>hi</body></html>`
built the right DOM but raised four parse errors on the way; `<html><head><title>t</title></head>`
put the title in the body, because by the time the title arrived the parser was in `in body` and
the head was closed; and every real page, which writes its tags out, walked this path. The arms now
consume their own: `<html>` is created with the attributes it brought and switches to `before
head`; `<head>` is opened with its attributes and the mode switches to `in head`; `<body>` after
`</head>` is opened with its attributes, sets the frameset-ok flag to "not ok" — the spec's rule,
which the old path reached by accident through the nested-body error — and switches to `in body`. A
repeated `<html>` in `before head` or `after head` is the "in body" rule the spec defers to: a parse
error, and the attributes the element lacks copied onto the one already there, never overwriting
one it has. `ensure_html`, `open_head` and `ensure_body` carry the token's attributes now; every
other caller passes none.

Two tests. `explicit_prologue_tags_are_consumed` writes a document out in full and insists there is
not one parse error in it, the `<html lang>` lands on the document element, the title stays in the
head, a `<body onload>` right after `</head>` keeps its attribute, a `<head id>` keeps its own, and
a `<frameset>` arriving after an explicit body is refused as `unexpected-frameset` — the
frameset-ok flag's doing. `a_repeated_html_tag_merges_its_attributes` holds the second `<html>` to
one parse error and to the missing-attribute rule: `dir` is copied onto the element that has
`lang`, and a second `lang` is not.

Three ways this could have been left half-mended, each caught: the `<html>` tag reprocessed as of
old, the merge overwriting an attribute the element already had, and the consumed `<body>` leaving
the frameset-ok flag alone. All were caught by the intended tests and all undone by copying the
files back. 942 workspace tests, fmt clean.

**What this did not touch**: the frameset road is still broken a second way — the frameset is
inserted into the body the parser has just detached, and a `<frameset>` document loses it without
a word of error. That is the next fix and its own entry; the test that found it waits for the fix
to land. Nothing else in the parser moves: a token the prologue does not own is reprocessed exactly
as before, and the implied-structure tests, which is to say all of them until now, are untouched.

## [`a`](https://github.com/michielvgrootel/rustbrowser/commit/a945dd3) — A `transform`'s matrix found its reader, and the box is drawn into the plane its numbers name

`8` left six lengths and one percentage standing, the entry above closed the queue by giving the
percentage its road, and what is left of the queue is the three lengths no reader waited for —
`word-spacing`, `gap` and a `translate`. Of those three this is the one whose reader was half-built
all along: a `transform`'s matrix made a stacking context and nothing more — the plane a
transformed box is drawn into was decided by its `is_some()`, and its numbers, the `translate`'s
among them, were weighed by nobody. This is the entry that gives the numbers a reader, and it gives
it where `3` pointed all along: a painter applies the matrix.

**A plane, opened where the box's paint is opened.** The walk now opens a plane around everything a
transformed box paints — the layer that sank behind it, its own background and border, its children,
its words and its ring — and the list carries the plane as [`PushTransform`] / [`PopTransform`], the
scope an opacity group already had, the box painting inside it as though the page were its own
ground. The matrix the cascade settled is folded where it is worn the way `transform-origin`'s
default asks: §CSS-TRANSFORM-1 §5 measures a transform from the middle of the box's border box, and
the matrix carries no origin with it, so [`worn`] moves the plane to the box's centre, applies the
matrix there and moves back — a scale or a rotation turns about the box's own middle, and a
translation is itself however the plane is measured. An identity matrix costs no scope, being the
paint the box would have had with none, and a matrix with no area — `scale(0)` and its kin —
collapses the plane to nothing, the group drawn in it being dropped where the scope closes.

**One map for every item.** The rasteriser answers the scope the way it answers an opacity group:
what follows is redirected into a scratch buffer of the frame's own size, and the group is
composited back carried through the matrix — every destination pixel walked back through the
plane's map, and the group's own colour there, bilinearly sampled, blended source-over. That is one
piece of code for every item a list can hold, words and pictures included, and the file's own
account of what is approximate carries the cost: a slanted edge lands soft over the tap rather than
over the supersampled shape it was drawn from. A transformed scope keeps itself whole against
viewport culling as well — the matrix being able to carry an item anywhere the untransformed bounds
would not reach — and the list's short line carries the plane as `M` and `m`, every item a list can
hold having its letter.

Thirteen tests. Five in the list walk: the plane opens and closes around the box's paint, an
identity costs none, the origin is folded from the middle of the border box, the whole subtree
rides in the plane, and a page wears its transform as pixels from HTML to frame. Seven in the
rasteriser: a translation moves what follows, a rotation turns it, a scale grows it, planes nest
the way boxes nest, an opacity group inside a plane fades as one carried sheet, a matrix with no
area draws nothing, and a clip inside a plane cuts it. One in the core: culling keeps a transformed
plane whole.

Three ways this could have been left half-mended, each caught: the origin folding taken out of
[`worn`], the identity filter taken out of the walk with it, and the inverse map's sign turned in
the warp. All were caught by the intended tests and all undone by copying the files back. 939
workspace tests, fmt clean.

**What this did not touch**: the numbers are still folded where the declaration lands — a
`translate(2em)` is measured against the cascade's half-settled font, so a page that writes its
size after its transform still has the order of its declarations decide the answer, which is the
artifact every earlier entry built a road away from; the matrix has a reader now, and where it is
weighed from is unchanged. The click still answers to the untransformed rect — hit testing reads
the box where layout put it, not where its plane lands it — and `transform-origin` is a property no
sheet here reads: the walk folds in the default alone, the middle of the border box, and a page
that writes its own origin wears the default instead. The other two lengths of the queue keep their
waiting: `gap` until taffy reaches the containers a `gap` would part, and `word-spacing` until the
shaping it would travel to takes one.

## [`c`](https://github.com/michielvgrootel/rustbrowser/commit/c41487b) — A `text-indent`'s percentage was given its road, and is folded one box up where it is worn

`8` left six lengths and one percentage standing, and the percentage was the last of the seven —
the one the `b` entry had weighed its length half for and left declining, "for want of the width
it would have to be a share of": §CSS21 §16.1 names "the width of the containing block" as a
`text-indent` percentage's reference, and a declaration has no road to the width of the box around
it. This is the entry that builds the road, and the road runs through the layout.

**One share, one road, and two doors that hand it on whole.** [`indention`] keeps the share now —
a bare [`Length::Percent`], with `calc(1em + 10%)` still going, its share needing the same road
mixed with the font's terms — and the line breaker, which already weighs the length half off the
block's own settled font, resolves the share against the width of the containing block:
`block_children` is handed `indent_ref`, the width the container was placed in, one box up from the
content box `cb` below it, and `inline_container` answers `p * indent_ref`. Padding and border eat
into the content width and not into the share, and the font has no business with it at all: a 10%
indent of a 400px container lands 40px in from the container's edge, inside whatever padding the
block wears, and not 32px of the block's 320px content, and not 1.6px of a 16px font. The two
doors that fold an indent on the way down — [`inherit_from`] and the CSS-wide keyword door — pass
the share through whole, because §16.1's computed value is "the percentage as specified": a `10%`
of a 40px paragraph comes to a 10px span as the share, and not as the pixels a font would have
weighed it to. [`Length::made_absolute`] itself is untouched: `line-height` shares it, and a
line-height percentage is a share of the font, which is the fold it already makes. `indention`
leaves the [`length_no_share`] club behind — it is [`font_relative`] with the share kept and a
`calc`'s share refused — and the club has six members.

Three tests, one adapted. `a_text_indent_is_kept_as_the_length_it_was_written_as` takes `50%` and
`0%` into its kept shapes and keeps refusing `calc(1em + 10%)`, a bare `1.5`, `auto` and `normal`;
`a_text_indent_percentage_inherits_as_the_share_it_was_written_as` holds the two halves of the
section's computed value side by side at the inheritance door;
`a_percentage_indent_is_a_share_of_the_containing_block` lays a 400px container, a block with 40px
of padding and a 10% indent, and insists the first word starts at 80; and
`a_percentage_indent_hands_on_as_the_share_it_was_written_as` takes the share through `inherit`,
`unset` and `all: inherit`.

Three ways this could have been left half-mended, each caught: the share folded against the content
width instead of the containing block's, the share folded against the font, and either door making
it absolute on the way down. All were caught by the intended tests and all undone by copying the
files back. 926 workspace tests, fmt clean.

**What this did not touch**: the three lengths `8` left standing that have no reader —
`word-spacing`, `gap` and a `translate` — which keep the fold `8` gave `word-spacing` until taffy
arrives for the containers a `gap` would part, a painter applies a `transform`'s matrix, or the
shaping takes a word-spacing. With this entry the queue `8` wrote is finished: the six lengths are
carried where a reader waits — `outline-offset`, `border-spacing`, `border-radius` — kept whole
where none does yet, and the percentage is answered one box up from where it is worn.

## [`f`](https://github.com/michielvgrootel/rustbrowser/commit/f7c9a3e) — A `border-radius`'s four corners were carried to the painter, where the box's own font weighs them

`8` left six lengths and one percentage standing, and `border-radius` was the last of the six — the
one whose reader was ready to hand from the start: the painter already read the four corners on
every box, cutting the background to them, drawing the border round them and standing the ring off
them, while the fold happened at the declaration, where the cascade has only a font half written to
go by. `border-radius: 1em` written above `font-size: 30px` rounded a corner with a 16px curve, and
the same two declarations in the other order rounded it with 30px — a page that wrote its radius
before its size got a corner drawn at the 16px every box starts on.

**Two halves of one curve.** [`Radii`] is the unmeasured half the style now holds — four
[`Length`]s the way [`Widths`] holds the four border widths — and [`Radii::at`] is the fold that
answers the four [`Corners`] the display list has always carried, weighed by the box's own settled
font; `Corners` itself is unchanged, being the measured half the rasteriser draws with, and the six
places the painter read `style.radii` now ask for that fold. [`rounding`] is the seventh user of
[`length_no_share`], beside `spacing`, `indention`, `shadowing`, `shading`, `offsetting` and
`parting`, because §CSS-BG-3 §4.1's percentage names the box's own size as its reference — a road
the declaration has not, the reading [`indention`] takes of §16.1's width — so it is refused as it
always has been, with a bare number, `auto` and a keyword beside it. The four `border-*-radius`
longhands keep the term into the one corner each names through a new `corner_into`, and the
shorthand's one-to-four mirroring is unchanged. The property is not inherited, so the door [`copy`]
goes through hands the four terms on as they always have, and `initial` empties them to
`Radii::ZERO`.

Two tests, one adapted. `a_border_radius_keeps_the_lengths_the_page_wrote_in` pins the shapes at the
parse — `1em 2ex 3ch calc(.1em + 2px)` and `1rem` among them, with `10%`, a bare `1.5`, `auto` and a
fifth corner refused — and
`a_radius_written_before_its_own_size_rounds_as_much_as_after_it` draws the box both ways round the
size that decides it, reading the fill's curve off the display list: 30px either way.
`border_shorthand_accepts_any_token_order` reads the field as the lengths it is.

Two ways this could have been left half-mended, each caught: the weighing pinned to the size every
box starts on, and a share let through the reader. Both were caught by the intended test and both
undone by copying the file back. 923 workspace tests, fmt clean.

**What this did not touch**: the three lengths `8` left standing beside these three —
`word-spacing`, `gap` and a `translate` — none of which has a reader yet, and `text-indent`'s
percentage, which still wants a fold one box up from where it is worn. The three keep the fold `8`
gave `word-spacing` until a reader arrives: taffy has not reached the containers a `gap` would
part, a `transform`'s matrix is only ever asked whether it is there, and the shaping a
`word-spacing` would travel to asks a font for letter tracking alone. So the queue's last length is
`text-indent`'s percentage, and the last of the six that had a reader is done.

## [`3`](https://github.com/michielvgrootel/rustbrowser/commit/3f680c0) — A `border-spacing`'s two lengths were carried to the layout, where the table's own font weighs them

`8` left six lengths and one percentage standing, and `border-spacing` was the second of them to be
taken up — after `outline-offset`, and plainer than most, because it already had a reader at the far
end of the road: frits-layout's `border_spacing()` reads the pair every time a table is laid out, with
the table's settled font in hand, while the fold happened at the declaration, where the cascade has
only a font half written to go by. `border-spacing: 1em` written above `font-size: 30px` parted a
table's cells by 16px, and the same two declarations in the other order parted them by 30px — a page
that wrote its gap before its size got a gap measured at the 16px every box starts on.

**One reader, one door, and one reading that moved.** [`parting`] is the sixth user of
[`length_no_share`], beside `spacing`, `indention`, `shadowing`, `shading` and [`offsetting`],
because §CSS21 §17.6.1 gives the separated model's gap `<length> {1,2}` and nothing else: `10%` is
a declaration to drop like `auto`, a bare number or `medium`. A negative gap is a real distance the
page wrote and travels whole now, and the reading of it — no gap rather than an overlap — moved from
the parser to `border_spacing()`, where it happens after the fold; a `calc`'s sign forces the move
anyway, `calc(1em - 4px)` being a gap on a table big enough for it and no gap on a smaller one. The
property is not inherited, so the door [`copy`] goes through hands the terms on as they always have,
and `initial` empties them to `Length::Zero`; the user-agent sheet's `table{border-spacing:2px}` and
the `cellspacing` hint, which speaks through the same parse arm, both arrive as they always did.

Two tests, six adapted. `a_border_spacing_keeps_the_lengths_the_page_wrote_in` pins the shapes at
the parse — `1em 2ex`, `calc(.1em + 2px) 3ch` and `1rem 2rem` among them, with `10%`, a bare `1.5`,
`auto` and `medium` refused — and
`a_table_written_before_its_own_size_parts_its_cells_as_much_as_after_it` lays a table out both ways
round the size that decides it, insisting the cells part by the same 30px either way.
`border_spacing_folds_one_or_two_lengths_into_two_axes` reads the field as the lengths it is, and
five cascade tests read the same field off the UA sheet and the legacy attributes.

Two ways this could have been left half-mended, each caught: the weighing pinned to the size every
box starts on, and a share let through the reader. Both were caught by the intended test and both
undone by copying the file back. 921 workspace tests, fmt clean.

**What this did not touch**: the four lengths `8` left standing beside these two — `word-spacing`,
`gap`, `border-radius` and a `translate` — and `text-indent`'s percentage, which still wants a fold
one box up from where it is worn. Two of those lengths are worth a word, because they are not ready
to be carried the way these two were: `gap` and a `translate` have no reader yet. Flex and grid
containers have not reached taffy, so nothing asks a `gap` anything, and a `transform`'s matrix is
only ever asked whether it is there — the plane a transformed box is drawn into is decided by its
`is_some()`, and its numbers, the `translate`'s among them, are weighed by nobody. They keep the
fold they have until a reader arrives, the reading `8` gave `word-spacing` — a length kept where
nothing measures it would be weighed by nobody — and `border-radius`, whose radii the painter draws,
is the one of the four left that is ready for this entry's shape.

## [`f`](https://github.com/michielvgrootel/rustbrowser/commit/fd77a1f) — An `outline-offset` was carried to the painter, where the box's own font weighs the ring's stand-off

`8` left six lengths and one percentage standing, and `outline-offset` is the first of them to be
taken up — and the plainest of the seven, because the family it belongs to had already been carried
halfway: `c` carried the border and outline widths to the layout as lengths, and `outline_width`
has been measured by [`outline()`] — which already knew the style's size — ever since. The stand-off
beside it was the last `f32` left in the family, folded by `px_into` at the moment the declaration
was applied, against the element's font only as far as the cascade had written it.
`outline-offset: 1em` written above `font-size: 10px` stood its ring off 16px, and the same two
declarations in the other order stood it off 10px — a page that wrote its ring before its size got a
ring measured at the 16px every box starts on.

**One reader, one door, and no fold to write.** [`offsetting`] is the fifth user of
[`length_no_share`], beside `spacing`, `indention`, `shadowing` and `shading`, because §CSS-UI-4
§3.5 gives the stand-off a `<length>` grammar with no percentage, no keyword and no share of
anything in it: `10%` is a declaration to drop like `auto` or a bare number, and so is `thin` — a
stand-off is not a `<line-width>`. A negative stand-off is a real distance — the ring may be drawn
back inside the box it rings — and travels whole, and a `calc` whose sign only the font can settle
waits for the painter the way a shadow's softening does. [`ComputedStyle::outline`] weighs the
stand-off with [`Length::off_font`] against `style.font.size` — the same settled font the ring's
width is already weighed by — and answers the ring's four parts in pixels; the painter's walk of it
needed no change, and the property is not inherited, so the door [`copy`] goes through hands the
term on as it always has, and `initial` empties it to `Length::Zero`.

Three tests, one adapted. `an_outline_offset_keeps_the_length_the_page_wrote_in` pins the shapes at
the parse — `1ex`, `calc(.1em + 2px)` and `1rem` among them, with `10%`, a bare `1.5`, `auto` and
`thin` refused — and the same-named test in each of frits-css and frits-paint reads the ring both ways
round: off a 30px font both orders stand off 60px, and a ring of `medium` stood off by `1em` of a
10px box rects the border box outset by 13 in either declaration order.
`an_outline_takes_width_style_and_colour_in_any_order` reads the field as the lengths it is.

Two ways this could have been left half-mended, each caught: the weighing pinned to the size every
box starts on, and a share let through the reader. Both were caught by the intended test and both
undone by copying the file back. 919 workspace tests, fmt clean.

**What this did not touch**: the five lengths `8` left standing beside this one — `word-spacing`,
`gap`, `border-spacing`, `border-radius` and a `translate` — and `text-indent`'s percentage, which
still wants a fold one box up from where it is worn.

## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/8df53b2) — A `box-shadow`'s four lengths were carried to the painter, where the box's own font weighs them

`d` named one more for the queue as a finding rather than a fix: `box-shadow`, whose four lengths are
folded where they are written exactly as the three the entry had just carried were. This takes up that
finding, and it is `d`'s shape again with the inheritance half removed — which is most of it — and one
length more. The artifact was the same one in the same place: the four distances were folded against
`ValueCtx::font_size` at the moment the declaration was applied, which is the element's font only as
far as the cascade has written it. `box-shadow: 2em 0` written above `font-size: 30px` cast its copy
32px off, and the very same two declarations in the other order cast it 60px — a page that wrote its
shadow before its size got a shadow measured at the 16px every box starts on.

**The painter is where the font has settled by then.** [`paint_backdrop`] and [`paint_self`] push the
shadow items and hold the box's rect already — which is what the finding was pointing at — and they
now weigh the four distances with [`Length::off_font`] against `style.font.size`, the size the box's
border and background are drawn at, through the new [`BoxShadow::off_font`], which answers a
[`ShadowPx`] for the display list to carry: the shadow item holds measured pixels now, the rasteriser
having no font of its own to weigh a term with. [`BoxShadow`] holds `x`, `y`, `blur` and `spread` as
[`Length`]s, and `shading` keeps `px`, `em`, `ex`, `ch` and a `Calc` with no percent term in one — the
same handful of terms [`shadowing`] keeps. The rasteriser's reading of a softening below zero is
unchanged and now more often reached: a `calc(1em - 4px)` kept whole travels to the pixel and clamps
there, as the style's docs promise.

**A share no grammar offers, and a door that hands the terms on raw.** Of the four refusals
[`length_no_share`] now carries, this is [`shadowing`]'s again in another property: §CSS-BG-3 §6.1's
grammar is `inset? && <length>{2,4} && <color>?`, and `<length>` is a length — the section names no
reference a share would be taken of. So `10%` is not a value this engine is short of a reference for
but one the property does not take, and it takes the whole shadow down with it as a too-few length
does. A negative offset or spread is a real distance — a shadow may be drawn back up into the box it
is cast from — and travels whole. The door is where this entry differs from the one above it: `d` had
to fold three lengths at [`copy`] because a shadow of letters is inherited and computes to pixels,
and this property is not inherited and computes to the terms it was written in, so `copy` clones them
as it always has, and the box that receives a paragraph's `2em` weighs it off its own font when it
casts it — a fold at the door would have answered 80px for it instead of the 20px a 10px span
measures.

Five tests, one adapted. `a_box_shadow_keeps_the_lengths_the_page_wrote_in` pins the shapes at the
parse — `1ex`, `2ch`, `calc(.1em + 2px)` and `1rem` among them, with `10%` refused in the place a
spread stands as readily as the place an offset does, a bare `1.5`, `auto` and one bad shadow in a
list of two refused, and a negative offset and spread and a `calc` softening kept;
`a_box_shadow_written_before_its_own_size_holds_the_same_length_as_after_it` reads the two lengths on
either side of the size that decides them; `a_shadow_casts_by_the_font_the_box_ends_up_wearing` reads
what the page ends up with off the display list, both orders casting 60px off a 30px box;
`a_box_shadow_is_handed_on_as_the_terms_it_was_written_in` holds the door, with `initial` emptying the
list it starts on; and `a_softening_the_font_leaves_below_zero_softens_nothing` holds the crisp edge a
negative softening lands on. `background_shadow_and_transform` reads the field as the lengths it is.

Three ways this could have been left half-mended, each caught: the weighing taken back out of the
display-list walk and the font pinned to the size every box starts on, a share let through the reader,
and the door folding what it should hand on raw. None escaped, and no backup was made — every mutation
was undone by copying the file back, which moves an mtime forward rather than into the past. 916
workspace tests, fmt clean.

**What this did not touch**: the six lengths `d` left standing — `word-spacing`, `outline-offset`,
`gap`, `border-spacing`, `border-radius` and a `translate` — and `text-indent`'s percentage, which
still wants a fold one box up from where it is worn.

## [`d`](https://github.com/michielvgrootel/rustbrowser/commit/d533eaa) — A `text-shadow`'s three distances were carried to the painter, and inherit as the distances the box above cast them at

`b` left seven of the eight lengths `8` listed arriving in pixels, and said two of the seven are
inherited and want its shape: `word-spacing`, which `8` said has no reader, and `text-shadow`, whose
three offsets would have to be lengths inside the list the property carries rather than one field beside
it. This is that one, and it came out the more expensive of the two — three fields to change instead of
one, and a fold to write three times over at each of the two doors. Three pixel figures were folded
where the declaration landed, against `ValueCtx::font_size`, which is the element's font only as far as
the cascade has written it: `text-shadow: .1em .2em .05em` written above `font-size: 40px` cast its copy
1.6px away and softened it 0.8, and the same two declarations in the other order cast it 4px and
softened it 2.

**The painter is where the font §CSS-TEXT-DECOR-3 §4 means already stands.** The section's computed
value is "three absolute lengths" and the property is inherited, a paragraph's shadow belonging to the
words of the `<em>` inside it, so the three distances are measured by the box whose letters the copy is
cut from and come down as the figure that box settled on. [`TextShadow`] holds `x`, `y` and `blur` as
[`Length`]s now, `shadowing` keeps `px`, `em`, `ex`, `ch` and a `Calc` with no percent term in one, and
[`paint_text`] weighs all three with [`Length::off_font`] against `style.font.size` — the size these
very letters are shaped at. A shadow that came down from a block above is pixels by then, which is the
other half of the same section and the half [`ComputedStyle::inherit_from`] answers through
[`TextShadow::made_absolute`]: the 10px `<em>` under a 40px paragraph of `.1em .2em` has its copy laid
4px and 8px off, where a fresh `.1em` of its own 10px would have sat a quarter as far away.

**One entry, three lengths to fold at each of the two doors.** `inherit`, `unset`, `all: inherit` and
`revert` do not come through [`ComputedStyle::inherit_from`]; they go through `copy`, which clones the
field off the box it copies from. That arm cloned a `Vec<TextShadow>` whole, which asked nothing of it
while each entry held pixels and would have handed `Em(0.1)` to a 10px span the moment an entry holds a
term — the span that *names* its paragraph's `.1em` standing a quarter as far from its own words as the
span that only inherits the same declaration. `8` found this door, `b` wrote its fold before the hole
opened, and this entry does the same with three lengths per entry rather than one field, which is the
only way in which it differs from the three lengths that went through those two doors in the entries
above it.

**A share no grammar offers, and a softening whose sign is the font's.** `shadowing` refuses a
percentage, and of the three refusals [`length_no_share`] now carries this is the plainest: §4 has no
`<percentage>` in the grammar at all, so `10%` is not a value this engine is short of a reference for
but a value the property does not take, and it takes the whole list down with it as `inset` and a fourth
length do. Keeping the shape moved one more rule off the pixels and onto the length — a softening may
not be negative, and `no_softening` now refuses the terms that can never come out of any font on the
positive side, `-2px` as before and `calc(0px - 1em)` along with it. `calc(1em - 4px)` is not one of
those: its sign belongs to the font it is finally drawn at, so it is kept, and the painter takes no
softness from it once that font has left it below zero.

Six tests, two adapted. `a_text_shadow_inherits_the_distance_and_not_the_term` holds `.1em .2em .05em`
against a 40px box and a 10px one and says which shape comes down as pixels, with a zero arriving as the
zero every other path makes and an offset leaning back to `-8px`;
`a_shadow_keeps_the_lengths_the_page_wrote_in` pins the shapes at the parse — `1ex`, `2ch`, `calc(.1em +
2px)` and `1rem` among them, with `10%`, a bare `1.5`, `-2px`, `calc(0px - 1em)` and one bad shadow in a
list of two refused and `calc(1em - 4px)` kept;
`a_shadow_written_before_its_size_holds_the_same_length_as_after_it` reads the three lengths on either
side of the size that decides them, and its three paint twins read what the page ends up with:
`a_shadow_written_before_its_size_casts_as_far_as_one_written_after` at the distance the copy sits,
`a_little_word_casts_the_shadow_the_paragraph_above_measured` at the distance it sits from smaller words
than its own, and `a_softening_the_font_leaves_below_zero_softens_nothing_at_all` at what a softening is
worth once its font has run out. `a_word_casts_the_shadows_the_page_wrote` reads the field as the
lengths it is, and `a_wide_keyword_hands_on_the_figure_the_property_computed_to` takes `text-shadow` in
beside the three it already walks through `inherit`, `unset` and `all: inherit`, with `initial` emptying
the list it starts on.

Seven ways this could have been left half-mended, each caught: the fold taken back out of the
inheritance, the wide keywords left cloning the raw entries, the three lengths folded where the
declaration lands, the painter reading only the pixels and letting every other term fall to nothing, a
share let through, a negative softening kept, and the painter's clamp left out. None escaped, and no
backup was made — every mutation was undone by copying the file back, which moves an mtime forward
rather than into the past. 911 workspace tests, fmt clean.

**What this did not touch**: six of the seven lengths `b` left standing — `word-spacing`,
`outline-offset`, `gap`, `border-spacing`, `border-radius` and a `translate` — and `text-indent`'s
percentage, which still wants a fold one box up from where it is worn. One more joins the queue as a
finding rather than a fix: `box-shadow`, whose four lengths are folded where they are written exactly as
these three were. It is not inherited, so only the order artifact is in it, and its painter has the
box's own rect in hand and could weigh the rest there — which is also why this entry left it alone
rather than half-change a second property whose softening it had just read about.

## [`b`](https://github.com/michielvgrootel/rustbrowser/commit/bfff1cf) — A `text-indent` was weighed where its line is broken, and inherits the distance the block above measured

`8` left eight lengths arriving in pixels and said three of the eight are inherited and want its shape.
This is the second of those three: `text-indent`, which unlike `word-spacing` has a reader, and its reader
is the line breaker. The figure was folded where the declaration landed, against `ValueCtx::font_size`,
which is the element's font only as far as the cascade has written it — so `text-indent: 2em` written above
`font-size: 30px` moved a block's first line 32px and written below it 60px. And because the folded figure
*was* the computed value, the 40px paragraph that wrote the `2em` handed its 32px down to every block under
it: one rule's order read out across a subtree.

**The length now travels to [`inline_container`], which is where the block's font has been settled.**
Pixels, `em`, `ex`, `ch` and a `Calc` with no percent term in it keep their shape through the cascade, and
[`Length::off_font`] weighs them against the font of the block whose line is being broken — the block's own
size where the declaration was written, and already pixels for a block that inherited one. That is
§CSS21 §16.1's other half as much as its order half: the indent computes to an absolute length, so the
10px block under a `2em` of 40px is handed the 80px the block above measured, and not a `2em` of its own
smaller font, which would start its first line 20px in.

**A shape kept is a shape every door has to fold.** `inherit`, `unset`, `all: inherit` and `revert` do not
come through [`ComputedStyle::inherit_from`]; they go through `copy`, which reads the field off the box it
copies from. That arm copied `text_indent` whole, which asked nothing of it while the field held pixels and
would hand `Em(1.5)` to a 10px block the moment it holds a term — 15px of blank space for the block that
*names* its paragraph's `1.5em`, where the block that only inherits the same declaration stands at 60px.
`8` found this door for `line-height` and `letter-spacing`; here the fold is written before the hole is,
and leaving it out is one of the five mutations below.

**A percentage is refused, and this one is a real declaration.** `8` refused `150%` because §CSS-TEXT-3
§7.2 names nothing for a share to be taken of. §16.1 is not so tight: it takes a `<percentage>`, measures
it as "a percentage of the containing block width", and even leaves the share standing in the computed
value. What this engine lacks is somewhere to put the answer — the width the section names belongs to the
box *around* the one that wears the indent, the line breaker has only that inner width in hand, and
[`Length::off_font`] would weigh a share off the font, which is a different question entirely. So
`indention` declines percentages, `0%` along with `50%` so that one arm answers for the whole grammar; `1.5`
and `auto` are refused as they were, and `rem` and the four viewport terms still fold where they stand. The
share is a finding rather than a fix, and it goes into the queue below with the lengths it belongs to.

Six tests, three adapted. `a_text_indent_inherits_the_distance_and_not_the_term` holds `2em` against a 40px
block and a 10px one and is the one that says which shape comes down as pixels;
`a_text_indent_is_kept_as_the_length_it_was_written_as` pins the shapes at the parse — `-24px`, `1ex`,
`3ch`, `calc(1em + 4px)` and `2rem` among them, with `50%`, `0%`, `calc(1em + 10%)`, `1.5`, `auto` and
`normal` refused; `a_text_indent_written_before_its_own_size_means_the_same_as_after_it` and its layout twin
`an_indent_written_before_its_own_size_indents_as_much_as_after_it` read the `em` on either side of the size
that decides it, once in the style and once at the x a first word starts at;
`a_text_indent_comes_down_as_the_distance_the_box_above_measured` and
`an_inherited_text_indent_arrives_as_the_distance_and_not_the_term` lay a 10px block under a 40px one of
`2em` and insist its first line starts 80px in, where a block that wrote `80px` itself starts it; and
`a_wide_keyword_hands_on_the_figure_the_property_computed_to` takes `text-indent` in beside the two
properties it already walks through `inherit`, `unset` and `all: inherit`, with `initial` landing on the
same zero a style starts on. `rem_follows_the_root_while_em_follows_the_parent` keeps its `rem` proof and
gained the shape the `em` travels in, while `em_and_rem_mean_different_things_per_field` and
`children_inherit_and_the_wide_keywords_step_back` read the field as the length it is.

Five ways this could have been left half-mended, each caught: the fold taken back out of the inheritance,
the wide keywords left copying the raw term, the `em` folded where the declaration lands, a share let
through, and the length weighed at the line breaker by a foreign 16px font. None escaped, and no backup was
made — every mutation was undone by copying the file back, which moves an mtime forward rather than into
the past. 905 workspace tests, fmt clean.

**What this did not touch**: seven of the eight lengths `8` listed still arrive in pixels — `word-spacing`,
`text-shadow`, `outline-offset`, `gap`, `border-spacing`, `border-radius` and a `translate`. Two of the
seven are inherited and want this entry's shape: `word-spacing`, which `8` said has no reader, and
`text-shadow`, whose three offsets would have to be lengths inside the list the property carries rather
than one field beside it. To those seven this entry adds `text-indent`'s percentage, which wants a fold one
box up from where the value is worn — the containing block's width, which the block that wears an indent
does not itself carry.

## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/8fa962f) — A `letter-spacing` was carried to the shaping as a length, and inherits as the distance it came to

`3` said its own property was not the fourth of the readers `5` left folding. This one is. `letter-spacing`
was weighed against `ValueCtx::font_size`, the element's font as far as the cascade had written it, so
`letter-spacing: 2em` written above `font-size: 30px` spaced the letters by 32px and written below it by 60.
The length now travels to [`FontSpec::tracking`], the property's only reader, which weighs it off the font
that shapes the glyphs — this box's own size where the declaration was written, and already pixels for a box
that inherited one.

**A wide keyword handed on the wrong figure, and that one was `3`'s to leave.** `inherit`, `unset`,
`all: inherit` and `revert` do not arrive at [`ComputedStyle::inherit_from`]; they go through `copy`, which
reads the property's field off the box it copies from. `3` folded a length at the inheritance and never
looked at the other door, so the 10px span under a 40px paragraph of `line-height: 1.5em` stood on 60px when
the paragraph's figure reached it by inheritance and on 15px when the span asked for the same figure by
name: `Em(1.5)` came through whole and the span weighed it off its own 10px. A CSS-wide keyword hands on a
*computed* value, and a computed length is an absolute one, so the door now makes the fold inheritance
makes. [`Length::made_absolute`] names it once and `LineHeight::inherit`, `inherit_from` and `copy` all ask
it — which is also why `initial` has to come back a `Length::Zero` rather than a `Px(0.0)`, the length a
style starts on being the one it steps back to.

**`word-spacing` keeps the fold it had, because nothing reads the field.** It is parsed, inherited and
carried by `all:`, and no code in this engine asks it anything: the shaping it would travel to hands a font
letter tracking alone, and cosmic-text 0.19 has no word-spacing to be handed — the gaps of a shaped run are
the shaping's own business. A length kept there would be weighed by nobody, so the two properties have one
parse arm each now, and the split says which is which and why.

**A share is still refused, and now for the property's own reason.** `ValueCtx::px` has no containing block
to fold `150%` against, and the old fold took that for a verdict on the value; `spacing` refuses a
percentage and any `Calc` carrying one because §CSS-TEXT-3 §7.2 writes the value as `normal | <length>` and
names nothing a share here could be taken of. A bare `1.5` goes the same way — that spelling is
`line-height`'s. `rem` and the four viewport terms fold where they stand, their references settled before
the declaration is, and `normal` stays the zero it always was.

Eight tests, and one that only changed shape. `a_letter_spacing_inherits_the_distance_and_not_the_term`
holds `.5em` against a 40px box and a 10px one and is the one that says which shape comes down as pixels;
`a_letter_spacing_is_kept_as_the_length_it_was_written_as` pins the shapes at the parser, `normal`, `1ex`
and `rem` among them, with `150%`, `1.5`, `calc(1em + 10%)` and `auto` refused;
`a_letter_spacing_written_before_its_own_size_means_the_same_as_after_it` and its layout twin
`a_letter_spacing_written_before_its_own_size_spaces_as_much_as_after_it` read `2em` and `calc(1em + 4px)`
on either side of the size that decides them, once in the style and once in the advance a shaping gives;
`a_letter_spacing_comes_down_as_the_distance_the_box_above_measured` and
`an_inherited_letter_spacing_arrives_as_the_distance_and_not_the_term` lay a 10px box under a 40px one of
`.5em` and insist it spaces by 20px, as wide as a box that wrote the `20px` itself;
`a_wide_keyword_hands_on_the_figure_the_property_computed_to` walks `inherit`, `unset` and `all: inherit`
through the door that measured 15px — for `line-height` as much as for `letter-spacing` — with a ratio still
travelling whole and `initial` still landing on the start; and
`an_em_of_tracking_is_weighed_by_the_font_that_shapes` measures one `.5em` over a 16px word and a 24px one
and asks that the two distances stand in the ratio of the two fonts. `letter_spacing_adds_up` now writes a
length where it wrote a figure.

Five ways the mending could have been left half done, each caught: the fold taken back out of the
inheritance, the wide keywords left copying the raw term, the `em` folded where the declaration lands, a
share let through, and the length weighed at the shaper by a foreign 16px font. None escaped, and the backup
that let one slip in `3` was designed out — every mutation was undone by copying the file back, which moves
an mtime forward rather than into the past. 899 workspace tests, fmt clean.

**What this did not touch**: eight of the nine lengths `3` listed still arrive in pixels — `word-spacing`,
`text-indent`, `text-shadow`, `outline-offset`, `gap`, `border-spacing`, `border-radius` and a `translate`.
Three of the eight are inherited and want this entry's shape; the five after them are not, and want `5`'s.

## [`3`](https://github.com/michielvgrootel/rustbrowser/commit/35b56f5) — A ratio, a length and a share were kept apart in `line-height`, and each inherits as itself

`5` took the last of the readers that measured a length the cascade had already folded. This is not a
fourth of those but one property whose single pixel figure had three separate mistakes behind it, only one
of which is the fold the last three entries worked through.

**A `<percentage>` was refused outright.** `line_height` took its figure from [`ValueCtx::px`], which has
no containing block to fold a share against and answers `None`, and the property read that as a verdict on
the value rather than on its own context: `line-height: 150%` was dropped whole, though §CSS21 §10.8
lists `<percentage>` among the values and points it at the current font size — the one reference this
property has always had lying about, and the one the fold never thought to ask for.

**A `<number>` inherited the pixels it had been folded into.** §10.8 makes the computed value of a
`<number>` the number, so every box it reaches multiplies its *own* size; this one multiplied the size of
the box that wrote it and handed the answer down, so a 10px element under a 40px paragraph of
`line-height: 2` was laid out on 80px lines where the spec gives it 20. A bare number is how the property
is usually written — `line-height: 1.5` — so it was the ordinary page that took the wrong figure at every
change of size below its paragraph.

**An `em` answered to the order of two declarations**: `line-height: 2em` written above
`font-size: 30px` measured 32px and written below it 60px, the same complaint as `1`, `c` and `5`.

**`FontSpec::line_height` is a [`LineHeight`] now** — `Normal`, `Number(f32)` or `Length(Length)` —
because the three do not agree about what a box below inherits, and a pixel figure cannot say afterwards
which of them was written. `font_relative` parses the length as the last three commits left it, so pixels,
a share, an `em`, `ex`, `ch` and a whole [`Length::Calc`] travel unmeasured while `rem` and the four
viewport terms fold where they stand. [`FontSpec::line_box`] is the property's only reader and was already
being asked by everything that needed an answer — the shapers' metrics, the line boxes, and the share a
`vertical-align` percentage is measured against — so the measurement moved and none of them did.
`font:`'s leading funnels through the same handler, so `font: 12px/1.5 serif` keeps a ratio too, and a
number that is not finite is refused, a ratio now travelling further than the box that wrote it.

**[`LineHeight::inherit`] is where the shapes part**, and it is the part worth reading twice: the number
travels whole, and the length is weighed by the font of the box that wrote it and comes down as that many
pixels, because §10.8 makes an absolute length the computed value of a length. That goes deliberately the
other way from `5`, where a rule inherited by a smaller `<span>` weighs itself by the span's font: a
line-height inherited across a change of size does not re-measure itself at all. The difference is that
the spec says so of this property, and of no other in these entries.

Five tests, and three reading a stored figure that is no longer the point.
`a_line_height_inherits_in_the_shape_it_was_written_in` holds all three shapes against a font of 30 and a
font of 10, and is the one that says which shape comes down as pixels;
`a_line_height_is_kept_in_the_shape_the_spec_wrote_it_in` pins them at the parser, the share among them,
with `rem` folded and `NaN` refused;
`a_line_height_written_before_its_own_size_means_the_same_as_after_it` reads `2em` and `150%` on either
side of the size that decides them; `a_line_height_number_is_still_a_ratio_wherever_it_lands` lays a 10px
block under a 40px one of `line-height: 2` on 20px lines; and
`a_line_height_length_arrives_below_as_the_pixels_it_computed_to` lays a 10px block under a 40px one of
`line-height: 2em` on 80px, in either order of the parent's two declarations.
`em_and_rem_mean_different_things_per_field` and `font_shorthand_carries_every_part` now read the ratio
they used to read as pixels, and `explicit_line_height_wins` builds the line-height rather than the figure.

Five ways the mending could have been left half done, each caught: the number folded at the inheritance,
the length carried down for each box to re-weigh, the number folded where it is written, the share refused
as it used to be, and the `em` folded at the font in force. The second escaped its first attempt, and the
reason is worth keeping: the check restores the file from a backup, which moves its mtime backwards, and
the tests then ran against the build of the *mutated* source. With the mtime moved forward it fails as it
should — and the test that let it go had been too weak to catch it either way, never changing the child's
size, which is the only place the two shapes differ. 891 workspace tests, fmt clean.

**What this did not touch**: nine properties whose length is folded the moment the declaration is applied,
so the field arrives in pixels and no reader ever gets the term back — `letter-spacing`, `word-spacing`,
`text-indent`, `text-shadow`, `outline-offset`, `gap`, `border-spacing`, `border-radius` and a
`translate` — each of them measuring 16 on a box that ends up wearing 30 when the size is written after
the length. Four of the nine are inherited, and so want the shape this entry took rather than the one `5`
took. `background-position: left 2em` is still on the axis its keyword spoke for, as `1` recorded.

## [`5`](https://github.com/michielvgrootel/rustbrowser/commit/5df5c7a) — A rule's weight and its stand-off were carried to the shaping that draws it, font and all

`c` left one reader folding where it stood, and it was the last of them. `font_relative` measured a
rule's weight and its stand-off against `ValueCtx::font_size` — the element's font as far as the
cascade had written it — because a thickness's percentage is a share of that figure
(§CSS-TEXT-DECOR-4 §2.4) and [`ValueCtx::px`] has no such reference to fall back on. An `em` shares the
figure and folded with it, so the order of two declarations reached the picture:
`text-decoration-thickness: 0.5em` written above `font-size: 24px` drew a rule of eight pixels and below
it one of twelve, on a page where nothing about the word had changed.

**Both fields are `Option<Length>` now**, and `font_relative` keeps rather than folds: pixels, a share,
an `em`, `ex` and `ch`, and a whole `Calc` all travel, while `rem` and the four viewport terms fold
where they stand, their references being settled before a declaration is. Whoever draws the rule
measures it — `frits_paint` shapes the letters, holds the box's `font.size` to shape them with, and asks
[`Length::off_font`] the same question of the thickness and of the stand-off. That is also where an
`auto` thickness falls back to the metric the font carries, untouched by any of this.

**The measurement is the drawing box's own font**, which is worth writing down beside the two fields: a
rule inherited by a smaller `<span>` now stands off, and weighs, by the span's font rather than by the
paragraph's that first asked for it. The fold read the paragraph's, because the paragraph was where the
declaration was applied; the two are one box whenever a page rules its own words, which is nearly every
page that writes this property. A percentage stays a share of the font for both — §3.3 says so of a
thickness, and this engine has always said so of a stand-off, though §3.4 spells that one
`auto | <length>` and takes no share at all. Refusing a share there would be a change to what is
accepted rather than to where it is measured, and this entry does not make it.

Two tests added and two widened where a folded figure was the thing pinned.
`a_rule_weighs_and_stands_off_by_the_font_it_is_drawn_under` draws one declaration under two fonts,
written on either side of the size — a thickness of twelve pixels at 24 and of twenty-four at 48, a
stand-off of `calc(0.5em + 2px)` moving the rule 14 and then 26;
`a_rule_keeps_both_of_its_distances_for_the_font_that_draws_it` pins what the style carries, `rem`
folded and `from-font` and `auto` still no distance written down; and
`a_decoration_writes_its_line_its_shape_its_colour_and_its_weight` with
`an_underline_offset_is_a_distance_the_page_writes` read their distances as distances now. One way the
mending could have been left half done, caught: the term folded again in `font_relative`, which fails
four tests across two crates. 886 workspace tests, fmt clean.

## [`c`](https://github.com/michielvgrootel/rustbrowser/commit/ca755a8) — Border and outline widths were carried to the layout as lengths, to be weighed by the box's own font

`1` gave a slot to one of the two readers that still folded a length where they stood. This is the
other, and it reaches further than the position's three terms did: `<line-width>` is what `border-width`
and its four longhands, `outline-width` and the two shorthands that carry them speak, and every one of
them reached the style already folded. `edge_into` went through [`ValueCtx::px`], which is
[`Length::resolve`] under the font in force at the declaration — so `border-width: 1em` on a box told
`font-size: 20px` after it drew a border of sixteen, and one of twenty written before it, while the same
figure written in `padding` measured twenty either way, having travelled as a [`Length`] since `a`.

**`Widths` is `border-width`'s four sides held as [`Length`]s** and [`Length::off_font`] is the
measurement they wait for. Every reader that had a `ComputedStyle` under it — the layout's box model,
its collapsed table borders, the painter's frame and [`ComputedStyle::outline`] — turned out to be
holding the box's own font in the same hand, so the fold moved rather than the plumbing.
`outline_width` became a `Length` for the same reason and is measured by `outline()`, which already knew
the style's size.

**`line_width_len` replaces that fold and `numbers`**, which served it: the three keywords arrive as
figures, `rem` and the viewport terms fold where they stand, and an `em` waits — with `ex` and `ch` at
half its measure, which is the measure [`Length::resolve`] gives them. `mirror` and `numbers` went with
the fold they were written for, `Widths::from_1_4` doing the shorthand's mirroring the way [`Sides`] and
[`Edges`] do theirs.

**A percentage stays refused, and worth finding out why**: `<line-width>` is `<length [0,∞]>`
(§CSS-BG-3 §3.3) rather than a `<length-percentage>`, so `border-width: calc(1em + 10%)` is no value at
all. The refusal already sitting there is the property's own reading, then, and not the `vertical-align`
symptom wearing another property's clothes — it is pinned as one now, alongside `auto` and the intrinsic
keywords.

Three tests. `a_border_measures_its_em_by_the_box_it_is_drawn_round` lays a box out under a border
written on either side of its own `font-size` and asks the same content box of both, with `thick` and
`2rem` pinned as the figures they are; `a_border_weight_keeps_its_em_and_refuses_a_share` holds what the
style carries, refusals among it; and `a_ring_weighs_its_em_by_the_box_it_rings` grows one written ring
from 12 to 22 by growing the box it rings. Two ways the mending could have been left half done, each
caught: the term folded again in `line_width_len`, which fails the storage and the layout test, and the
term carried and then dropped by `off_font`, which fails the layout one. 884 workspace tests, fmt clean.


## [`1`](https://github.com/michielvgrootel/rustbrowser/commit/1ef87cd) — A picture's `em` was carried to the painter, which is where the box's font has been settled

`8` ended with two readers that still folded where they stood, and the first of them has now been given
a slot. `axis_offset` held pixels and a share for `background-position`, `object-position` and
`background-size` alike, and folded an `em` into the pixels under `ValueCtx::font_size` — the font in
force the moment a declaration is applied, not the one the element ends up wearing. The order of two
declarations was therefore said out loud by a picture: `background-position: 2em` on a box told
`font-size: 30px` measured 32 written before it and 60 written after, where the same distance written in
`margin` measured 60 either way, having travelled as a [`Length`] since `a`. `ex` and `ch` went the same
way, and a `calc` with an `em` in it went along with them.

**`AxisOffset` is `{ px, em, share }`**, the third slot answering for the box's font the way
[`Length::Calc`]'s does, and `at(spare, font)` measures it. [`PositionAxis::place`] takes the font
through to it, so a fitted picture and a tiled one are asked the question the same way. `axis_offset`
keeps `Em`, and `Ex` and `Ch` with it — half an `em` each to [`Length::resolve`], so they wait in the
slot their own measure belongs to — while `rem` and the four viewport terms still fold where they stand:
the root has been styled and the window is known before a declaration is applied, which is precisely the
test an `em` fails.

**The painter was already the only thing** holding the room a share is measured against, and it turned
out to be holding the font as well: `tiling`, `bg_size` and `fit_picture` take one argument more, every
caller having had `style.font.size` in its hand all along.

**A property that forbids negatives** — `object-position`, which has a box to keep a picture inside —
forbids a negative `em` term alongside a negative pixel figure. Their total cannot be known before the
font is, and the painter is written for an offset that never goes below zero. `background-position`,
which said yes to hanging over an edge from the start, keeps the sum whole instead.

Three tests added and one rewritten. `a_position_keeps_the_em_and_the_share_for_the_painter_that_has_both`
holds what the style carries in both orders of two declarations, with `rem` pinned as the term that still
folds; `a_wallpaper_measures_its_em_by_the_box_it_is_tiled_in` puts a copy at 22 rather than 34 and asks
one sum all three of its questions at once;
`a_pinned_picture_measures_its_em_by_the_box_it_is_pinned_in` does the same for an `<img>`; and
`a_picture_is_pinned_to_the_edge_it_is_given`, which had pinned `left 2em` of a 12px font at 24 pixels,
now pins the two as two. Two ways the mending could have been left half done, each caught: the term
folded back in the parser, which fails four tests across two crates, and the term carried and then
dropped by `at`, which fails the two that paint. 881 workspace tests, fmt clean.

**What this did not touch**: `background-position: left 2em` still puts its distance on the axis the
keyword already spoke for, which is not how a browser reads that two-token form — a question about which
axis a value answers, not about which font measures it.


## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/83462f6) — A `calc`'s `em` was given a slot of its own, to be measured by the font of the box it lands on

`a` ended with one term of the distance still folded too early to be right: an `em` written on its own
travelled whole and was measured by the font the box ended up wearing, while the same `em` written inside
a `calc` had been multiplied out in the parser and answered for whichever font was in force the moment
the declaration was applied. The sum's shape was at fault rather than the property, and the note above
said what mending it would cost — a third slot on `Length` and a revisit to everywhere one is resolved.
The slot is `Length::Calc { px, em, percent }`, and this is the revisit.

**The parser stops answering the question early.** `values::Calc::into_length` folded `em` and `rem`
into the pixel slot together, though only one of their two references is settled when a declaration is
applied: the root's font is, and the element's own is exactly what a declaration written beside it may
still change. The term is kept now, a lone `em` arriving as the `Length::Em` a plain `2em` arrives as and
a sum keeping it as one of its terms, so each is measured where its reference is; `calc_folds_like_terms`
holds the three shapes a sum with an `em` in it comes out as. `LengthRef` lost `em_px`, the fold that
read it being the only thing that did, while `rem` and the viewport terms stay folded where their
references are settled before they are wanted.

**Every reader of a sum was revisited.** [`Length::resolve`] takes the term off `ctx.font_size` as the
`Length::Em` arm beside it always did, so the properties that only ever ask that question — widths,
margins, padding, the insets — gained the late measurement without a line of their own. `len_v` answers a
percentage height itself, that being the one reference `resolve` must not be given, and its arm now adds
the term to the share: `height: calc(50% + 2em)` on a box told `font-size: 30px` is 160 in a 200px block
(`calc_mixes_pixels_an_em_and_a_vertical_percent`, was `..._and_a_vertical_percent`). `len_line` takes
the term off that same font and the share off that box's own line box, the pair §10.8.1 names, so
`calc(1em + 50%)` on such a box is thirty and twenty — and where it used to be thirty of a font the page
had not finished writing. `a_distance_written_in_pieces_takes_each_piece_where_it_belongs` carries it now
beside `calc(1em + 4px)` and `calc(2em)`, each written on either side of the `font-size` it is measured
by and asked to land the box where the same distance written as one figure lands it.

**Two readers folded where they stood**, having nowhere at the time to carry a third term:
`axis_offset` kept pixels and a share for the painter of `background-position` and `object-position`,
and `font_relative` — a rule's weight and the stand-off of its underline — took both relative terms off
one font in any case. Each multiplied the term by `ValueCtx::font_size`, which is the figure the parser
used to, so neither moved: those two properties settle their percentage in the same breath as the term,
which is precisely what the others cannot. That is what the note said, and it stood for three entries.
A reader with a folded pair turns out to have been a reader that needed a slot of its own: `1` gave the
first of the two to the painter, `c` carried the same shape out to `<line-width>` — which had no `em`
inside a `calc` to blame, since it folded a lone `em` under the same half-settled figure — and `5` took
the last of them to the shaping that draws the rule.

Five ways the mending could have been left half done, each caught: the term dropped from `len_line`; the
term read off the line box while the share was read off the font; the term dropped from `resolve`; the
term dropped from `len_v`; and the term folded back in the parser as it was, which fails six tests at
once. What moved is the order of two declarations: a `calc` already read under the right font lands where
it landed, and one read under a font half settled now waits for the one its box wears. 290 layout tests,
878 workspace, fmt clean.

## [`a`](https://github.com/michielvgrootel/rustbrowser/commit/393ff83) — An inline told a distance in pieces was moved by what the pieces added up to, each off its own measure

`b` ended with the property reading every value it has and turning one way of writing two of them away:
`vertical-align: calc(4px + 50%)` reached the parser as a `Length::Calc`, [`Length::resolve`] declined
its percent term for want of a reference, `ctx.px` declined the whole after it, and the declaration was
dropped. §10.8.1 writes no third value for a sum. Its table sets `<length>` and `<percentage>` side by
side under one reading — "Raise (positive value) or lower (negative value) the box by this distance (a
percentage of the 'line-height' value)" — so pixels with a share added to them is that distance written
in pieces, each piece measured off its own figure and the pieces then added. `Length::Calc` had already
done the arithmetic down to those two: a pixel figure and a share, and nothing else. So what was missing
was a place rather than a parser. The fold belongs where the line-height is known, and the cascade,
which applies a declaration as it comes to it, is the one place that does not know it.

**The distance travels whole.** `VerticalAlign::Length(Length)` is the one distance the property has
now, `Length(f32)` and `b`'s `Percent(f32)` folded into each other — which is what the section's own
grouping asks for, and what lets a sum ride along for nothing instead of needing a variant of its own.
`frits_css::properties` hands the `Length` over with one exclusion: `auto` and the intrinsic keywords a
parsed length can also answer with are no distance, so the declaration is dropped and the initial value
stands. `a_percentage_of_line_height_is_kept_a_share` pins those refusals beside the two sums kept whole
— `calc(4px + 50%)` and `calc(50% - 2px)`, the share first and the pixels subtracted both coming out the
same pair of terms — and beside a `2em` kept an `em` rather than the pixels of a font half settled.

**The fold** is `len_line`, and it is the sibling of `len_v`. Where that helper takes the percent terms
of the vertical used lengths off the containing block's *height* because §10.5 measures them there, this
one takes them — a bare `Length::Percent` and the share of a `Calc` alike — off the line box of the box
the value was written on, because §10.8.1 measures them there. The two differ in one more way worth
writing down: a percentage height can be indefinite and behave as `auto`, and this reference never is.
`line_box()` answers with the written `line-height` or with the 1.2 em `normal` makes of a font, the same
reading `b` took, so a share is never left without a figure. What of the distance is not a share goes to
`Length::resolve` with that same box's font in the context beside it — an `em` is the box's own, a `rem`
the root's, the viewport units the viewport's — and the two containing-block fields of that context go
unread, every percent term having been taken of the line box before `resolve` was asked. `box_rise` asks
one question of `asking`, the box the value stands on; `against` keeps answering for the six values that
name somewhere off a baseline rather than a distance from one.

**Moving the fold carries an `em` along with it.** `ctx.px` had folded a `vertical-align: 2em` against
whichever `font-size` had landed by the time the declaration was applied, so `#s{vertical-align:2em;
font-size:30px}` moved its box 30 and `#s{font-size:30px;vertical-align:2em}` the same box 60. Kept
whole, the `em` is the font the box ended up wearing either way — `b`'s reason, one unit further along.
`a_distance_written_in_pieces_takes_each_piece_where_it_belongs` writes four distances, `calc(4px + 50%)`,
`calc(50% + 4px)`, `calc(4px - 50%)` and a plain `2em` — `8` has since put three more in the same table —
and asks of each that it land a box where the same distance written as one figure lands it, and on either
side of the `line-height` or `font-size` it is measured by. That comparison alone would have passed
vacuously had a declaration simply gone unread — two boxes left standing where the line put them sit
together very well — so each case also asks that the box's own baseline sit the named distance off the
line's.

**An `em` inside a `calc` was the term that did not travel**, and it was not this property's to settle:
`Length::Calc` had two slots, and `values::Calc::into_length` folded the font-relative ones into the pixel
one while the declaration was still being applied. `calc(1em + 50%)` therefore answered for whichever font
was in force at that moment, whichever order the page wrote, and making it wait would have meant giving
`Length` a third slot and revisiting everywhere one is resolved — which
[`8`](https://github.com/michielvgrootel/rustbrowser/commit/83462f6) has since done, slot given and every
reader of one revisited, so the term waits now. Every `calc` of every property was folded that way;
`len_line`'s doc and the test's said so out loud rather than let the next reader rediscover it, and both
have since said the opposite.

**A cell is refused a distance by the same arm as ever** — §17.5.3's "sub, super, text-top,
text-bottom, \<length\>, \<percentage\>: These values do not apply to cells" — and `cell_align` is one arm
shorter now that a share is a distance rather than a variant beside one. Both loops that gather the
refusals carry `calc(6px + 50%)` in their lists
(`a_refused_value_still_puts_its_cell_among_those_that_set_the_baseline`,
`a_refused_value_still_asks_the_row_to_grow_for_its_baseline`), where such a cell had only looked right
because its declaration was never read at all. And
`a_box_that_asks_for_nothing_disturbs_the_line_no_more_than_it_must` gained the bare `0` and the
section's own `0cm`, the two figures that parse to a distance of nothing rather than to a pixel one.

One test, four widened, and the module header's `vertical-align` sentence naming a sum. Seven ways the
code was written wrong, every one caught: the `Calc` arm left out, so a sum's share answered nothing; the
share of the wrong sign; the share taken off the font rather than off the line box; the `em` measured by
the root's font; the distance folded for the box *aligned against* rather than the one told, which three
tests name; the guard on `auto` and the intrinsic keywords left out; and the distance left out of the
cell's refusal — that last landing, as the refusals before it do, in the arm `baseline` already sits in,
so it is the two tests that ask a row what it *does* that fail and not the one that pins the refused
values to a baseline. Written out and painted at 500×200, the four boxes of `50%`, `calc(4px + 50%)`,
`calc(50% - 2px)` and `calc(4px - 50%)` sit 20, 24 and 18 above the baseline they were standing on and 16
below it, to the pixel. 290 layout tests, 878 workspace, fmt clean.

## [`b`](https://github.com/michielvgrootel/rustbrowser/commit/b30c72a) — An inline told a percentage was moved by that share of the line-height of the box it was told

The value `4` handed on and `c` named last, and the only one of the property's ten whose reference is
another property: "Raise (positive value) or lower (negative value) the box by this distance (a
percentage of the 'line-height' value)", its table adding "Percentages: refer to the 'line-height' of
the element itself". What was missing was a place rather than a reading. §10.8.1 goes on to ask for
"for <percentage> and <length> the absolute length" as the *computed* value, which only a cascade that
settles a block's properties in one go could store: this one applies a declaration as it comes to it —
`em` works that way, and `ctx.font_size` is refreshed as soon as `font-size` lands for exactly that
reason — so folding a share there would answer for whichever of `line-height` and `vertical-align` the
page happened to write first, and `vertical-align: 100%; line-height: 30px`, one way of writing a
superscript, would be lifted by the line-height it inherited rather than the one it was about to be
given. So the share is kept whole, as `VerticalAlign::Percent(f32)`, and `box_rise` folds it in the one
match that already reads the other six values; `ctx.px` goes on folding a `<length>` as it always did.
Both of those arrangements are `a`'s to undo a commit later: the two variants became one `Length`, and
the `<length>` went down to the layout to sit beside the share it is so often added to.

**The share belongs to the box that was told.** `box_rise` is given two boxes now: `against`, whose
font the two script positions, `middle` and the two text edges are measured from, and `asking`, the box
the value stands on, whose `line_box()` the share is taken of. Nothing but a nesting tells them apart,
so `a_percentage_is_a_share_of_the_box_it_was_written_on_and_not_of_the_one_it_moves` writes `50%` on
an outer span of `line-height: 40px` whose words are written in a span standing on 20px, and asks for
the word to ride 20 — the 10 that reading `own`, the ascent and descent `2` carried in for `middle`,
would pay is the box the fragment *moves* rather than the box §10.8.1 names, and every other test in
the property would have stood either way. `normal` takes the reading the section leaves open and
becomes the 1.2 em `FontSpec::line_box()` makes of a font, which is also the figure a run's own line
box is measured by; a written `line-height` comes down the tree as the length it was folded to, so a
share on a span inside a block of 20px lines is a share of 20 whether or not the span says anything
about its lines. A *numeric* line-height folds the same way here, at its element's own size, which is
this engine's reading of `line-height` rather than the section's and long predates this commit; a
percentage written under such a parent shares that fate.

**A cell is refused the share, and a sum with a percent term in it never arrived.** §17.5.3's list of
what a cell may not use — "sub, super, text-top, text-bottom, \<length\>, \<percentage\>: These values
do not apply to cells; the cell is aligned at the baseline instead" — takes the percentage in with the
rest, so `cell_align` refuses it at each of the four places a cell's value is asked and the cell still
shares the row's baseline as one of the cells that *set* it, the two tests of that refusal now
carrying a sixth value each. `calc(4px + 50%)` stayed an invalid declaration whole in what this commit
left: the percent term wants the element's line-height and [`Length::resolve`] was handed a containing
block, so the sum arrived as nothing and the initial value stood, the share alone crossing into the
layout. `a` reads that sum, which is what turns a cell written the same way into a refusal rather than
an accident, and both lists into seven values.

Verified by 3 new tests and two widened, 289 layout and 877 workspace, fmt clean, and by mutation:
eight ways the code was written wrong, every one caught. The value left unread; the share taken off the
box *aligned against* rather than the box told, off the font rather than off its line box, and off the
box being moved instead of the box that was told; the share of the wrong sign; the cell's refusal left
out of `cell_align`; the share folded in the cascade against the font; and the share kept as `50.0`
rather than `0.5`. The refusal mutation fails the two tests that ask a row what it *does* — gathering
its baseline over the cells riding it, and growing for the deepest of them — and not the one that pins
six refused values to that one baseline, an unmapped percentage falling in the `dy` and the placement
match into the arm `baseline` already sits in. That is the equivalence `c` wrote up for the five
refusals before it, and the reason both of those tests are written round the row rather than the match.

Nothing of the property was unread when this was written. What was left was a sum rather than a value: a
`<length>` added to a `<percentage>` having no reader anywhere in the engine, `line-height` not being
among the references `Length::resolve` was given — since read by `a`, one commit and no new value later.

**And a correction to two sentences of `c`, which stand corrected in its entry.** It said §10.6.1
defines a content area as the font's own box one `font-size` tall, and that the no-shape fallback in
`crate::text` leaves a fifth of an em below its baseline. The section defines nothing so tidy — "The
height of the content area should be based on the font, but this specification does not specify how. A
UA may, e.g., use the em-box or the maximum ascender and descender of the font" — and the fallback
leaves not a fifth but whatever the *line box* leaves under its 0.8 em ascent, which is 0.4 em under a
1.2 em `normal`. The em box is one of the two readings the section permits and the fifth follows from
that box being one em tall end to end; both are the engine's own figures, as `CONTENT_ABOVE`'s doc now
says. The same wording is in `c`'s own message, which is history and stays as it was written.

## [`c`](https://github.com/michielvgrootel/rustbrowser/commit/67fd87a) — An inline told text-top or text-bottom was lined with the font it was aligned against

The last two keywords §CSS21 §10.8.1 has, and the pair that turns out not to be about the line box at
all: "Align the bottom of the box with the bottom of the parent's content area", and the same sentence
with `text-top` and the top in the place of both. A content area is the font's own box, and §10.6.1
stops short of saying how tall that box is — "The height of the content area should be based on the
font, but this specification does not specify how. A UA may, e.g., use the em-box or the maximum
ascender and descender of the font" — so the em box, one `font-size` tall, is the reading this engine
takes: neither the box a `line-height` makes nor the line box that `8`'s two values are pinned to.
Three pairs of edges had to be told apart in this property. These are the pair that neither `8`, which
pins an aligned subtree
to a line, nor `2`, which measures a box's midpoint against a font, could have answered: what is wanted
is one edge of a box level with one edge of a font, and nothing of the line either edge stands in.

Where inside that em box the baseline stands the section leaves open as well, and this engine reads no
metric off a face, so `CONTENT_ABOVE` joins `SUB_SHIFT`, `SUPER_SHIFT` and `X_HEIGHT` as a figure written
down here rather than measured: four fifths of an em above the baseline, which is the ascent
`crate::text` gives a Latin face when a run shapes nothing at all, the two now saying the same thing
about where a font stands; and a fifth below it, which follows from that box being one em tall end to
end rather than from the fallback, whose baseline has the whole 0.4 em of a 1.2 em `normal` line box
left under it. `box_rise` is handed the box's own ascent and descent, which is what `2`
carried in for `middle`, and answers the font it is aligned against times four fifths less that ascent,
and that descent less a fifth of the same font. The *aligned-against* font both times, which the new
tests hold to the way `a_middle_is_measured_off_the_font_a_box_is_aligned_against` holds `middle`: inside
a parent that was itself raised, the edge rides the parent's lift, so a box whose parent is a `super`
puts its top 12 above the baseline the `super` left its parent on and 17 above the line's
(`a_text_edge_inside_a_raised_box_rides_the_lift_it_was_given`). What the box is measured by is what
`middle` settled: a word's own box is the one its `line-height` makes, a picture's or `inline-block`'s its
margin box, which is what the section asks of an atomic inline and what `measure_atomic` already splits
the baseline from (`a_picture_told_its_text_edge_is_measured_by_its_margin_box`).

Neither value is a lift, which is worth saying as plainly as `middle`'s opposite-of-its-name was. A box
told `text-top` in a line of its own lifts until its top reaches the em top — 12 above the baseline of a
15px font, its own 20px `line-height` box then hanging 8 below that baseline, the box moved being a
line-height box and the edge it was lined with belonging to an em box. A box told `text-bottom` can go
*further down*: where the line's baseline was put by a neighbour's bigger font, that font's em bottom sits
below the baseline, and the box has to be sunk to reach it
(`a_box_told_its_text_bottom_lines_its_bottom_with_the_font_it_was_aligned_against`, under a neighbour
standing on a 60px `line-height`). So the value that names a *top* is the one that only ever lifts, and
the room the line makes for either is the room `line_room` has asked for a raised box since `4`.

The cell's half of §17.5.3 moved out of the cascade and in here. `frits_css::properties` had `text-top` and
`text-bottom` arriving already turned into `baseline` — that being the answer §17.5.3 makes a cell give,
pre-paid in a keyword table that cannot know what kind of box the value lands on: right for the box the
section is speaking of, and the price of the inline's answer everywhere else. `7` had already called it
the right answer for the wrong reason. The two arrive as themselves now, and the refusal is what
`cell_align` answers — the question every reading of a cell's value puts, of which there are four: the
`dy` match that drops a box into the room the row left, which is the same match that reads `top`,
`middle` and `bottom` for a cell; the row's baseline gathered over the cells that ride it; and the *two*
halves of the question a cell asks its row to grow for that baseline, `tally_rows` measuring ahead and
`place_row` laying out.

Two tests were written for the refusal rather than one, because a row does two things with a baseline.
`a_refused_value_still_puts_its_cell_among_those_that_set_the_baseline` has a 32px cell told each refused
value beside a 12px one: the two share a baseline, and it is the shallow cell that comes down, which says
the row took its baseline from the refused cell rather than from somewhere that cell never asked to stand.
`a_refused_value_still_asks_the_row_to_grow_for_its_baseline` makes the deep cell's depth a 40px padding
instead, where the room is *not* already there and the row has to be grown to 137 for the five lines
beside it — and the row is grown that much whatever the page spelled the ask as. The old
`a_value_a_cell_may_not_use_puts_it_on_the_row_baseline` gained the keyword the cascade had stopped
folding, and still pins all five refusals to one baseline in a row nobody grew.

Verified by 6 new tests and one widened, 287 layout and 874 workspace, fmt clean, and by mutation: nine
ways the code was written wrong, run as ten. The two values left unread, the top edge taken off the em
bottom and the bottom off the em top, both read as a lift with the box's own metrics thrown away, the
figure dropped to three quarters of an em, and the keywords folded back to `baseline` by the cascade each
fail the four line tests. The cell's value read raw fails where the row's baseline is gathered and fails
nowhere at the `dy`, that match answering a refused value out of its catch-all arm — the wrap there says
the rule rather than paying for it — and read raw at either half of the growth question it fails nothing
either, the other half growing the row regardless; only the two of them broken together come out as the
shortage the growth test measures. Left undone when this was written, and taken up by `b` above: the
`<percentage>`, which the cascade folds to nothing at all for want of a line-height to fold it against —
a share of the element's own `line-height` wanting the layout's reference rather than the cascade's.


## [`2`](https://github.com/michielvgrootel/rustbrowser/commit/c3ef0ec) — An inline set to middle was put by its midpoint on the half x-height, usually a move down


The last value the breaker was handed and did not use, and the only one of the seven that asks for a
measurement of the box rather than a distance off a baseline: "Align the vertical midpoint of the box
with the baseline of the parent box plus half the x-height of the parent." So `box_rise` is given the
box's own ascent and descent, and `align_box` carries them down from the fill loop — a word's box being
the one its `line-height` makes, a picture's its margin box split by the baseline `measure_atomic`
handed back, which is the box §10.8.1 says to align for "all other elements".

The engine has no x-height. What the measurer returns is a line box's ascent and descent, which is
nothing a lowercase `x` reaches, so `X_HEIGHT` joins `SUB_SHIFT` and `SUPER_SHIFT` as a figure written
down here rather than read off a metric: half the em, of which `middle` takes the half, a quarter of the
font above the baseline the box was aligned against. *Against*, which the section fixes and which this
engine could easily have got wrong now that the box's own metrics are in the same function — a 9px span
in a 15px line rides 3.75, not the 2.25 its own font would have asked for
(`a_middle_is_measured_off_the_font_a_box_is_aligned_against`, mirroring the same wording for the two
script positions). Inside a box that was itself raised the midpoint is set off that box's raised
baseline rather than the line's: the five the `super` asked for, with the quarter of the font over the
top of them (`a_middle_inside_a_raised_box_rides_the_lift_it_was_given`).

What measuring a midpoint amounts to is worth saying plainly, because it is the opposite of what the
name suggests: a text box, whose ascent is normally the deeper half of its box, is moved *down* by this
value until its middle clears the baseline by the quarter font, and a picture standing on its baseline
comes down by half its height less that quarter — six and a quarter for the 20px one the test measures,
where reading `middle` as a lift would have sent it up by very near the same
(`a_box_whose_middle_is_below_its_baseline_is_lowered_by_it`,
`a_box_told_its_middle_sits_on_the_half_x_height_of_its_parent` for the box moved and the line around it
left the same height and baseline it had).

`middle` is the reason `5` had to come first. A cell's own `middle` reaches its words by inheritance in
this engine, and a cell's middle is §17.5.3's — the middle of the room its *row* left, which
`table_children` goes on settling. Read here with the inherited copy still counting as the words' own
ask, `middle` would have lifted a centred cell's words a second time inside the line they are written
on.

Four tests, and the formula fails all four however it is written wrong: left unread, read as a plain
lift of half the x-height, measured off the whole of the x-height, and with the box's own half taken the
other way. 281 layout tests, 868 workspace.

## [`5`](https://github.com/michielvgrootel/rustbrowser/commit/ef4d9ec) — A value written on the box holding a line stayed with that box, and did not reach its words

A correction to one clause of `4`, and the smaller kind of change: no new value is read, one that was
being read too widely stops.

`vertical-align` is not inherited — §10.8.1's own table says so, its initial value being `baseline` —
and this engine inherits it anyway, because that is how a `<tr>`'s HTML `middle` arrives at a `<td>` at
all. `4` read an inherited copy as the box's own ask, which is right one level down a chain, where the
copy came from an inline that really was aligned, and wrong at the top of one: the box carrying the
value there is a block or a cell, and the property applies to neither. So the words inside a cell told
`middle` were about to be lifted a second time as soon as the line breaker read `middle` at all, and a
`vertical-align: top` written on a `<div>` pinned the words of its first line to the top of that line.

`align_box` now begins its walk with the holding box's own value already in force, so the first inline
written into a block that was told something is a box that was told nothing. A cell's words stay on the
baseline of the line they are written on while the row moves the cell around them; what a block was told
moves nothing, which is what §10.8.1 says of a box that is neither inline-level nor a cell. What an
inline was told itself still counts, whichever way it points, and is still measured off the font of the
box it is aligned against.

`a_value_written_on_the_block_moves_no_word_written_inside_it` (was
`..._lifts_no_word_written_straight_into_it`, whose expectation was the thing that changed) walks
`super`, `sub`, `top`, `bottom` and a `<length>` on the block and asks each time for a line that never
moved, then keeps the two cases that should still move: a span told `sub` inside a block told `super`
comes down a fifth of the *block's* 15px, and a span told `top` goes to the top of its line whatever its
block was told. Verified by mutation: seeding the walk with CSS's initial value rather than the holding
box's own fails that test and no other. 277 layout tests, 864 workspace.

## [`8`](https://github.com/michielvgrootel/rustbrowser/commit/ad780d8) — An inline set to top or bottom was pinned to that edge of its line, and the line grew away from it

The two values that were left behind are not aligned with a baseline at all, which is why they could
not come in with `4`. §10.8.1 aligns them with the line box, and what it aligns is not the box that was
told but that box's *aligned subtree*: "The aligned subtree of an inline element contains that element
and the aligned subtrees of all children inline elements whose computed 'vertical-align' value is not
'top' or 'bottom'. The top of the aligned subtree is the highest of the tops of the boxes in the
subtree, and the bottom is analogous." Two consequences for a line breaker, and they pull in opposite
directions: a box told an edge is not carried along by the lift it was written into, and everything
written inside it that was not told an edge is.

**A fragment is pinned rather than raised.** `Edge` is the small type for the two values,
`Frag::pin` carries the subtree's root and the edge it goes to, and `align_rise` became `align_box`
because it now hands back a rise *and* a pin. Where a value naming an edge turns up in a chain the
adding stops there, the subtree above that box having left it out; the raises and lowers written
*below* it stay on as offsets off the subtree's own baseline
(`a_box_told_an_edge_is_left_out_of_the_lift_above_it` holds both halves — the pinned word goes to the
top of the line while the word beside it in the same raised span stays lifted).

**The line is measured once the whole subtree is in.** A pinned fragment asks the fill loop for
nothing — `line_room` hands back zero for it — because the room a pinned box needs is the room of its
subtree, and that is not known until the last fragment is on the line. Each subtree is then measured
from the baseline its own box rides, highest top and lowest bottom, and the line is grown to the height
that reaches and not one pixel more, on the side away from the edge. That is §10.8's "In case they are
aligned 'top' or 'bottom', they must be aligned so as to minimize the line box height": the 40px box
told `bottom` makes a 40px line where standing on its baseline it would have made one of 50, and the
words of the line come down the twenty that the growth is worth; told `top`, the same box takes the
line downward and leaves the baseline where the strut put it, the words beside it never knowing
(`a_box_pinned_to_an_edge_grows_the_line_the_way_away_from_it`, and
`a_box_pinned_to_an_edge_of_its_line_is_put_there` for the line that was tall enough already, where
the box moves and nothing else — not the height, not the baseline, not a neighbour).
`an_edge_pin_takes_the_words_written_inside_it_along` is the subtree rule made visible: a `super`
written inside a box told `top` is the box that reaches the edge of the line, and the rest of the
subtree hangs the five below it that the word was told.

Where the section leaves a freedom the engine takes a side. §10.8 goes on: "If such boxes are tall
enough, there are multiple solutions and CSS 2.2 does not define the position of the line box's
baseline." This breaker does not hunt for the tallest arrangement either — it grows the one side and
leaves the other to the strut and to the boxes standing on their baselines. And since it keeps fragment
boxes rather than inline boxes, an aligned subtree is measured by the fragments written in it rather
than by the height of the box that was told; for the common case of one run inside one span those are
the same figure.

Verified by mutation: taking the room back away, leaving a pinned box on the baseline, measuring a
subtree without the offsets written inside it, and growing the far side of the line each fail a test.
277 layout tests, 864 workspace.

## [`4`](https://github.com/michielvgrootel/rustbrowser/commit/70d9c69) — An inline set to sub, super or a length
was lifted off its baseline, and its line grew around it

This is not the corner the note `d` left; it is the other half of what the module header was still
carrying. §10.8.1 has been half in the engine for as long as this Log has been kept — the property
parsed, stored, `sub` and `super` and a length all arriving as values — and read by one kind of box:
the cell, which is lifted because a row is a box the layout measures a cell against. A line had no
such figure, so a `<sup>`, a footnote marker and a picture set `super` beside a paragraph all rode the
baseline the line handed out, and the section's "Raise (positive value) or lower (negative value) the
box by this distance" was written and ignored.

**A fragment carries how far its box was moved, and the line is measured around it.** `Frag::rise` is
that distance, `align_rise` works it out and `box_rise` is the one value's share of it (`align_rise` is
`align_box` since `8`, the method having gained a second thing to hand back): `sub` a fifth of
the font the box is aligned against below, `super` a third above, a `<length>` exactly what the page
named. Which font the two script positions are measured off is the part the section fixes — the box is
aligned against "the parent's box", so a 9px span set to `super` inside a 15px line rides five, not
three (`a_script_position_is_measured_off_the_font_a_box_is_aligned_against`) — and where those two
positions sit it leaves to the user agent, which is why `SUB_SHIFT` and `SUPER_SHIFT` are written down
here as the engine's own figures rather than read off a metric. The line then asks its ascent for
`asc + rise` and its descent for `desc - rise`, so the room comes out of the line rather than out of the
box: a raised superscript takes five above the baseline and the words beside it ride down with the
growth, which is why a line's baseline moves down instead of a superscript overrunning the block above
(`a_superscript_is_raised_and_its_line_makes_room`, `a_subscript_is_lowered_and_its_line_reaches_down_for_it`
— which of the two directions is visible in the baseline: a raised box moves it, a lowered one leaves it
where the strut put it). A `<length>` is the author's own figure, in either sign, and it moves a box
without stretching one (`a_length_moves_the_box_the_distance_it_names`).

**The lift is asked of every box the word was written in and paid once for each value.** A raised box
takes the baseline of everything inside it along with it, since §10.8.1 sets a `baseline` box on "the
baseline of the parent box" and the parent box of a word inside a raised span is that span, so the
walk adds the chain up rather than reading the innermost box alone. What it does not do is pay twice
for one value, and the reason is this engine's own: `vertical-align` is inherited here, which is how
`<tr>`'s `middle` reaches a `<td>` at all (the cascade's `a_table_arrives_as_html_leaves_it` pins that
down, CSS's own initial value being `baseline`). A box that was told nothing therefore arrives carrying
what it was written into, and CSS sets such a box on its parent's baseline rather than lifting it a
second time — so the walk compares each box's value with the one already in force and counts only a
difference. `a_raised_box_lifts_what_is_written_inside_it` asks for the same value carried three boxes
deep and gets one lift; `a_value_written_inside_a_raised_box_adds_to_the_lift_it_is_riding` asks for
`sub` inside `super` and gets five up and three down, which is neither value alone. The block holding
the line is never asked, the property applying to inline-level and table-cell boxes
(`a_value_written_on_the_block_lifts_no_word_written_straight_into_it`, renamed and widened by `5` to
`a_value_written_on_the_block_moves_no_word_written_inside_it` when the inherited copy stopped counting),
and an atomic box is aligned by
the value written on itself, its margin box being what moves
(`a_raised_picture_rides_the_line_it_was_placed_on` — a 10px picture raised five still stands inside the
20px line it was given, and a 20px one raised reaches the top of the line it made for itself).

Left undone, and by choice, when this was written: `top`, `middle` and `bottom` named edges of the line
box rather than a distance off its baseline, and this engine answered those three only for a cell, so an
inline set to one rode on (`the_values_that_name_a_line_box_edge_ride_the_baseline_on_an_inline`, which
was here to be changed rather than to agree — `8` took the two that name an edge, `2` the one that names
a middle, and the test with them); `text-top` and `text-bottom` arrived from the cascade's keyword
table already turned into `baseline`, which is how they stood until
[`c`](https://github.com/michielvgrootel/rustbrowser/commit/67fd87a) read them for a line and left the
cell's refusal to the layout; and a `<percentage>` never reaching the breaker, the cascade folding
lengths to pixels at computed-value time and having nothing to fold a percentage against — "what is
missing there is a reference rather than a reading", which is exactly how it turned out: `b` found the
reference where the layout reads the other six values, the element's own line-height folded from the
share the cascade passes down. `baseline` and `0px` are pinned as leaving a line exactly as the strut
made it
(`a_box_that_asks_for_nothing_disturbs_the_line_no_more_than_it_must`), and the corner stands where the
note `d` left it.

Verified by 10 new tests, 274 layout and 861 workspace, fmt clean, and by mutation. Taking the lift out
wholly fails eight of the ten, and the two that survive are the two that ask for nothing; asking the
innermost box alone instead of the chain fails the one that writes a second value inside a raised box;
letting a value inherited from the box above lift again fails the one that nests a box told nothing;
measuring the script positions off a standing 16px instead of off the font aligned against fails six;
not subtracting the rise where the box is placed fails eight; letting the descent ignore a lowered box
fails two and the ascent ignore a raised one three; a picture never lifted, or lifted without the line
hearing of it, fails its one each; reading `middle` as a lift for an inline fails the one that pins the
three edge values down; and starting the walk from the containing block's own value fails the one that
writes the value on the block.

## [`d`](https://github.com/michielvgrootel/rustbrowser/commit/d1ed3d2) — A column's borders are offered to
the two lines it bounds, and a column group's to the ends of its run

The first half of the note `5` left was a reading of the engine rather than of the section: "the box
tree reads no `<col>` beyond the width and the visibility the grid is built from". That is true of
the box tree and of nothing else — the cascade styles a column the way it styles a cell, which is
the only reason `col_width` and `col_is_collapsed` have been able to say a word about a `<col>`
since the column layer arrived. What a column cannot get is a box. §17.6.2.1 counts it and its group
among six kinds of box whose borders collapse, so their borders are read where their widths are read
and carried to the fight by hand.

**The column layer now says what each column was told about its borders.** `ColEdges` is the pair of
vertical lines a column bounds and nothing more: a column box reaches from a table's first row to
its last, so every horizontal line of the grid belongs to a row or a cell and to no column.
`ColLayer::declare` grows the new list beside the widths and the collapsed flags, three lists grown
in the one place for the reason two of them already were — a column may not come out with one
column's width, the next one's visibility and the third one's border. `col_edges` reads the two
edges an element has off `doc.computed`, and a `<col span=3>` bounds all three of its columns with
what it was given, its width having been read the same way since the beginning.

**A column offers both edges to every row's stretch of them, after the cells and before the table.**
It has no horizontal line to offer and no part of one, which is the whole difference between a
column and a row — a row is as wide as the table and lies along the top and bottom of every column,
a column is as tall as the table and lies along the left and right of one. The place in the order is
the precedence rather than an accident of typing: a tie goes to whoever offered first, and the
document puts a cell, a row and a row group above a column, a column above the `<colgroup>` it was
written in, and a group above the table. Nothing downstream of the offer changed a line: a column
that wins a line hands it to the cell and the table either side of it, and those are the boxes that
already keep a half and paint it (`the_border_on_a_col_fights_the_line_it_bounds`,
`a_columns_border_yields_to_the_cell_written_after_it` — which ties a cell's 3px against a column's
3px, gives the line to the cell, and then widens the column's to 5px to show that the order settles
a tie and nothing else). What is said of a cell's border is said of a column's: `hidden` beats
everything and takes the line out for the neighbour too, even when the line is the table's own edge
(`a_cols_hidden_border_takes_the_table_edge_off_the_page`), and a column §17.5.5 has collapsed
offers nothing at all, its 8px included (`a_collapsed_column_takes_its_borders_with_it`).

**A group's borders lie at the ends of its run, and at an end only if a column is still standing
there.** A `<colgroup>` is remembered apart from the columns it declares because it bounds something
they do not: the two lines at either end of the run, and none of the lines inside it — the line
between the two columns of a group of two stays whatever its cells and their own columns make it
(`a_colgroups_border_lies_at_the_ends_of_its_run`). The ends are bounded lines rather than
arithmetic: a run whose end column has been collapsed away leaves the group with no line to bind its
border to, which the test asks for at the table's own edge, where a border nobody shares is kept
whole by the table's box and would otherwise be the most visible mistake here
(`a_group_edge_the_run_was_collapsed_away_from_bounds_no_line`).

Left undone, and by choice: a column the layer declares past the last column of the grid offers
nothing, there being no line of the grid for it to be offered to. And the corner the note `5` left
stands as it did — a winner's stroke is drawn along the whole edge of the box that keeps it, so
where lines of unequal widths meet the wider one's pattern runs a little past the corner. Widths and
positions are right, and there is no snapshot oracle here to say where the pattern should stop, so
that stays where looking at it is the test.

Verified by 6 new tests, 264 layout and 851 workspace, fmt clean, and by mutation. Taking the column
phase out fails four of the six — the group's own borders are the one thing it does not reach;
taking the group phase out fails its two; letting a collapsed column keep offering its borders fails
the one test that collapses it; moving the column phase in front of the cells fails the tie, and
only the tie; a column that offers one edge instead of two fails the two that fight a right-hand
line; a group that offers every line of its run rather than the two at its ends fails both of its
own; and offering a group's ends wherever they fall numerically, rather than wherever a column still
stands, fails the one that collapses the column at the end.

## [`5`](https://github.com/michielvgrootel/rustbrowser/commit/5fa1ddb) — A collapsing table's borders are
fought over line by line, and what each box keeps is half of the winner

The note `3` closed is the one the table header has been carrying for two commits: §17.6.2 is here now,
and the reason it could not be settled where borders are drawn is the reason the section is short and the
layout is not. "Each border is drawn half inside one cell and half in the other", and so the cell whose
border lost to its neighbour's is spaced by nothing at all while the one that won is spaced by half of
what it asked for. Which room a box takes is settled before anyone reaches for a brush.

**Every line is settled before a box of the table is measured.** `collapse_borders` walks the grid the
placing pass will walk — the same `table_slots`, so a table measured against one grid and laid out over
another cannot be — and keeps two arrays of lines, `h[x][c]` the one above row `x` and `v[r][c]` the one
left of column `c`, each longer than the grid by one because the table's own top and bottom edges are
lines like any other. The tree is walked from its roots before the layout starts (`collect_collapse`)
rather than a table settled as the layout comes to it, because a table's outer border is wanted by
whichever box measures it from the outside — the block it sits in, the float beside it — and that
question is asked before an answer computed from inside could be of any use.

**A line is won by `hidden`, then by width, then by style.** `Collapsed::offer` is §17.6.2.1's list
whole: a `none` or `hidden` border offers nothing at all (`offered_width`), a `hidden` one beats what does
and takes the line out of the page width and all, the wider border then wins what is left, and between
two borders of one width `border_rank` reads the section's table of styles. What survives that goes to
whoever offered first, the table being walked from its top-left cell outwards — the section's "the border
with the smallest (x,y) position wins" arrived at by the order of the walk rather than by comparing
coordinates. The winner travels with more than its width, style and colour coming along with it, because
the box that lost a line is a box that still has to draw it.

**Each side keeps a half, and a line nobody shares keeps its whole.** That is the sentence about
half-and-half, a half inside each of the two boxes — but the other side is not always there. A row with
fewer cells than its neighbour leaves a hole in the grid, and the line above a hole has nobody to hand a
half to, so it stays whole on the side that has a box
(`a_line_nobody_shares_stays_whole_on_the_side_that_has_it`). A cell spanning columns sees several lines
along one edge and keeps the widest of the halves, the section conceding that a cell's used width may
vary along the edge length (`a_spanning_cell_keeps_the_widest_of_the_halves_along_its_edge`). The answer
reaches a box twice over: as the border that takes room, `used_borders`, the one door the layout goes
through and the reason measuring, placing, clipping, painting and clicking all read one figure; and as the
border that is drawn, `LayoutBox::used_borders`, which carries the winner's style and colour too and is
what `paint_self` now prefers to the sheet's own. A cell whose 2px dashed blue lost its right edge to a
neighbour's 6px solid red is spaced by 3px there and draws it solid red
(`the_wider_border_takes_the_line_and_its_neighbour_paints_like_it`,
`a_collapsing_cell_paints_the_border_the_layout_settled_on`).

**Rows and row groups hand their borders to the lines they lie along and keep none.** A row is as wide as
the table it stands in, so its top border lies along the top line of every column and its bottom along
the next, its own left and right borders landing on the outermost vertical lines of that row; having
offered them, the row's box is written into the map as four empty lines, reserving nothing and painting
nothing (`a_row_lays_its_border_on_every_line_it_reaches`). A row group's box is emptied the same way, its
borders going to the lines its first and last rows stand on
(`a_row_group_folds_its_border_into_the_lines_it_bounds`).

**The table gives up its spacing and its padding and fights for its edges like anything else.**
`border_spacing` answers no gap and `used_padding` no padding of a collapsing table's own, the cells
keeping theirs whole, and both are asked of the model rather than of the boxes so that a separated table
is laid out exactly as it was. The table's border is offered to the outermost lines and its box keeps the
outer half, the cells inside it the inner (`a_table_fights_its_own_border_with_the_cell_at_its_edge`: six
pixels asked for at the edge of a page stand there as six, and not as the eight that two boxes each
keeping their own border would put there). The model is inherited, which is how a table standing in a cell
of a collapsing one comes to collapse its own lines with nothing written on it
(`a_table_inside_a_collapsing_one_collapses_its_own_borders_too`) — and because the layout asks the table
it is laying out rather than the box it is placing, no table is ever half one model and half the other.

Left undone: columns and column groups, §17.6.2.1's third and fourth kinds of box, offer nothing to the
lines they cross. The box tree reads no `<col>` beyond the width and the visibility the grid is built
from, so a border written on a column goes undrawn rather than drawn wrongly. And a winner's stroke is
drawn along the whole edge of the box that keeps it, so where two lines of different widths meet the
wider one's pattern runs a little past the corner it belongs to; the widths, and so where everything
stands, are right.

Verified by 13 new tests, 258 layout and 845 workspace, fmt clean, and by mutation. Taking the halving out
of `kept` fails nine of the ten collapse tests — the one that stands is the table whose cells border
nothing; halving a line nobody shares fails the one test standing on such a line; letting `hidden` lose
its priority fails the two that hide a line; putting style before width fails the spanning cell; and a row
that stops offering its top border, a group that stops offering its own, a table that keeps its
`border-spacing`, a table that keeps its padding and a painter that draws the border its own sheet wrote
each fail their own test and nothing else.

## [`3`](https://github.com/michielvgrootel/rustbrowser/commit/3399927) — A row grown for its baseline is grown where its height is settled, and a cell reaching down fills to it

The note `7` left was one box short of a height everything else had taken. A row is grown for the
baseline its cells ride by `place_row`, once every cell of it has been laid out — which is after
`tally_rows` has summed the run of rows a `rowspan` has to fill. So a cell written in the row above
kept the run it was measured for and stopped 39px above the bottom of the row under it, box,
background and pointer together, in a table where every other box reached. The growth was not the
mistake; the pass it happened in was, and that is the same reason `tally_rows` exists at all: a
height a row has to have before it is measured can only be settled where the measurement is taken.

**The arithmetic moved out of both passes.** `baseline_growth` asks §17.5.3's question now, of a
`Reach` for each cell: how far below the top of its row the cell's first line is set, how far down
its content reaches, and what the cell carries below that content down to the bottom of the box its
row will hand it. The row is grown by the most any one of them is short of, the row's box being what
its tallest cell reaches. Both passes ask it — `place_row`, which has the cells laid out and reads
all three off the boxes it made, and `tally_rows`, which reads them off the layout `measure_cell`
throws away. A cell's two depths are measured from the top of *its row*, not from the top of the
page, which only shows when a table has a second row: counted from the page, every row under the
first was grown by all the height above it as well
(`a_row_is_grown_for_its_baseline_as_far_down_the_page_as_at_the_top`).

**A row settled ahead is grown before its runs are summed.** `tally_rows` gathers what its cells ask
while it measures them, grows each row it measured, and only then walks the reaching cells and sums
their runs — so the grown row is inside the run, and `place_row` finds the height settled and
stretches into it (`a_row_grown_for_a_baseline_carries_the_cell_measured_across_it`, the same table
as the test it replaces and the assertion turned round: the reaching box ends at the grown row's
bottom, and the table pays for the growing once). A row settled ahead says so on `RowTally::grown`,
and the pass that lays it out does not ask again. Asking again would be answered with nothing today,
the two passes having come to ask one question of one figure; the row's own word is what keeps that
from being a coincidence.

**The exclusions came across with the arithmetic.** A cell the page gave a height to is not one the
row is free to stretch, and ten lines written into a 20px box leave a row measured ahead at the 137
its baseline cell reaches — the height the same row comes to with that cell out of the table
altogether (`a_cell_told_its_height_asks_nothing_of_a_row_measured_ahead`). A cell told `top`,
`middle` or `bottom` is out too: the section sets the row's baseline "over all cells that have
'vertical-align: baseline'", and a cell standing somewhere else is aligned within the room the row
comes to anyway, however deep its lines
(`a_cell_told_somewhere_else_asks_its_row_for_no_room_to_reach_it`, one table written twice so that
both passes are held to it). And a cell reaching down past its row rides the baseline of the first
row it spans but sets none, its room being the run under it.

Left undone: the collapsed border model (§17.6.2) is still the one thing the table header says is
not here. Two smaller things showed while the arithmetic was being carried over, neither of them
changed by this commit. The room a cell is stretched into carries the tallest cell's bottom margin
*inside* it and takes the stretched cell's own bottom margin *out*, so a cell's `vertical-align`
divides a room its own margin has shrunk — the reading this engine has always made of a cell margin,
and one never set beside a browser's. And no test can see `RowTally::grown`: with both passes asking
one question the second asking answers nothing by itself, which is the agreement the flag stands in
for rather than the thing it makes happen.

Verified by 3 new tests and 1 rewritten, 248 layout and 832 workspace, fmt clean, and by mutation.
Taking the growth back out of the pass that settles the rows — going back to what this commit
replaces — fails the box written across the grown row, short by its 39 again; a told cell let to
ask, a cell told `bottom` let to ask, and a reaching cell let to set its row's baseline each fail
one; and reading a cell's depths off the top of the page rather than the top of its row fails the
row standing under another. Leaving both passes free to grow the row fails nothing, which is the
note above.

## [`7`](https://github.com/michielvgrootel/rustbrowser/commit/74d2792) — A row too short for a cell's baseline grows, and every cell fills the row its tallest box makes

§17.5.3 gives up another rule every time it is read for something else. The entry above found the row's
`height` and the table's minimum in it; the two rules here were both written into the code as
§17.5.2.2's, and one of them turns out not to have been missing at all.

**A row is the tallest box in it.** A row handed its cells its tallest *content* height and every cell
added its own padding and border back on top, so a row of differently dressed cells came out one cell's
words plus another cell's padding — taller than any box standing in it, and with its shorter cells
stopping short of the row's own bottom while the comment over the code said a cell's rectangle fills its
row. The section sizes a row against "cell box heights" and hands the same figure out the other way
round: "cell boxes that are smaller than the height of the row receive extra top or bottom padding".
`place_row` now pairs a row's content with the decoration of its tallest cell — the pair `tally_rows` had
been settling all along, the figure a `rowspan`'s run is summed against, the two passes having answered
for two heights of one row — and stretches each cell to that height less what the cell carries itself. A
row of one line standing on 40px of padding beside five plain ones is 98 tall rather than the 137 it was,
and both boxes reach its bottom (`a_row_is_as_tall_as_its_tallest_box_and_not_two_cells_added_up`).

**The reach a row has to grow into.** "The maximum distance between the top of the cell box and the
baseline over all cells that have 'vertical-align: baseline' is used to set the baseline of the row", and
the row's MIN "depends on cell box heights and cell box alignment (much like the calculation of a line
box height)" — the line-box rule for growing a box after what is aligned in it has asked for more room,
in a sentence the height entry had already quoted and not read to its end. Where the tallest box belongs
to the cell with the deepest baseline, the reach is free; where the deepest baseline belongs to a
shallower cell, the row was short, the shift was clamped, and the words sat at the bottom of a box too
small for them with their baseline 39px above the one they had asked to ride. `place_row` works the reach
out before it stretches anything and grows the row by what it cannot give, so every cell — box,
background, border and pointer — is filled to the grown row
(`a_cell_that_cannot_reach_the_rows_baseline_grows_the_row`). Two cells stay out of that arithmetic and
each was given a test for staying out: one the page gave a height to, which is not stretched and so has
no use for room the row would grow into
(`a_cell_told_its_height_is_not_grown_into_the_row_it_cannot_reach`), and one reaching down past the row,
which rides the baseline of the first row it spans but sets none.

**The gap that was not one.** `sub`, `super` and a length stood in the header among the readings of a
cell's `vertical-align` this engine did without, "which CSS sets *beside* that baseline rather than on
it". CSS sets nothing of the kind for a cell: "These values do not apply to cells; the cell is aligned at
the baseline instead." The default arm of the match has been the section's own answer since the day it
was written; it says so now, and the four refused keywords and a length are held on the row's one
baseline by `a_value_a_cell_may_not_use_puts_it_on_the_row_baseline`, the `<percentage>` that same
sentence refuses joining them with `b`. The keyword table in
`frits_css::properties` had `text-top` and `text-bottom` arriving at `baseline` because the strut's metrics
are not here — the right answer for a cell for the wrong reason, and still a line box's own business for
an inline one.
[`c`](https://github.com/michielvgrootel/rustbrowser/commit/67fd87a) took the two halves apart: those
keywords arrive as themselves now and are read by the line against the font's content area, while the
cell's refusal became `cell_align`'s to give at each of the four places a cell's value is asked.

Left undone when this was written and since taken up in `3` above: a row grown after `tally_rows` settled
it outran the one box measured across it, a `rowspan` written in the row above keeping the run it was
measured for and stopping 39px short of the bottom of the row that grew. It was the same shape of
problem that had made `tally_rows` settle a reaching cell's run ahead of its rows, and `3` closed it
the same way — by growing the row where the runs are counted, and holding the one test that had been
measuring the shortfall to the box reaching the bottom instead. The collapsed border model (§17.6.2)
remains the only thing the table header still says is not here.

Verified by 6 new tests, 245 layout and 829 workspace, fmt clean, and by mutation. The growth switched
off fails 3 and the fill switched back to the tallest content height fails 4 — two halves of one height,
which is why the tests that catch them overlap. A told cell let to demand the growth fails 1, a reaching
cell let to set the row's baseline fails 1, the refused values read as `top` fails 1, and the clamp taken
off a baseline cell fails 1, that clamp being all a cell the page sized is left with.

## [`2`](https://github.com/michielvgrootel/rustbrowser/commit/225b87f) — A table told how tall to be hands the rest to its rows, and a row told its height reaches it

Heights turned out to have been filed under the wrong section. The collapse work read §17.5.3 for what
it says about `visibility` and stopped, which left `table_wrapper` free to record that a row's own
`height` is ignored, "as a browser's is". It is not: the same section says a row's height "is the
maximum of the row's computed 'height', the computed 'height' of each cell in the row, and the minimum
height (MIN) required by the cells", and that a table's "any other value ... is treated as a minimum
height". It also withdraws two of its own promises — how a taller table's extra room is spread is not
defined, and what a height on a row group means is not defined either — so this entry is half finding
and half deciding.

**Layout** (`crates/frits-layout/src/flow.rs`). The row's own height is the only one of those three
figures a row can add before its cells have been read, so `row_floor` resolves it and `tally_rows` folds
it in ahead of the reaching cells. The ordering is the finding: a cell crossing a row that was promised
room has to find that room already in the run, or it grows the rows a second time into height that was
on its way there. A row's height is a content height here as a cell's is, the decoration of the tallest
cell riding on top of it, and a floor rather than a ceiling —
`a_row_that_wants_more_than_it_was_told_keeps_what_its_words_ask_for` holds the 5px row that a 40px word
makes 40 tall.

A table the page told how tall to be is stacked twice. The first stacking measures what the rows want,
and since a table's height is what its rows come to plus the gaps and borders, the difference between
that and the told height is exactly what the rows are short of: the boxes are dropped, `pending` is
truncated back to the mark it left (the trick `measure_cell` has always used for a `rowspan`), and the
parts are stacked again with every row grown. `stack_parts` is the loop that used to sit inline in
`table_children`, now that it is a procedure with a to and a fro. Only a told table pays for it, and the
way out of `tally_rows` that no-`rowspan` tables have always taken — nothing reaches anywhere, so no
measuring pass is needed — now has to know that a promised share cannot be answered from the cells at
all. What the rows divide is what is left over rather than the whole height, so a caption is as tall as
its words in a told table as in an untold one and the rows share what it leaves.

The other half of a minimum is elsewhere and smaller. A table told *shorter* than its rows had been
leaving them standing out of its own box, so `block_box` takes the larger of the told height and what
the children came to — for a table alone, with `min` and `max` keeping the last word after it.

**Two decisions.** An equal share to every row is what §17.5.3 leaves to the user agent, and it is taken
up because it is the split the engine already uses two sections back, when a run of rows comes up short
of a cell reaching over them — consistency where the text is silent rather than a new idea.
`rows_that_will_stand` is the edge that needs putting on it: a collapsed row has no box for a share to
sit in, and because the room a gone row gives back is room the table has, the rows left standing divide a
told height between them and the gone row is not felt in the arithmetic
(`a_collapsed_row_takes_no_share_of_a_table_taller_than_its_rows`). Row groups are left alone outright —
"CSS 2.2 does not define the meaning of 'height' on row groups" — and
`a_row_group_told_a_height_leaves_its_rows_to_their_own` holds the answer so that it reads as a decision
rather than as a rule nobody read. One test came out of the other algorithm for the same reason the rows
needed one: §17.5.2.1's fixed algorithm builds its own grid, and `collapse_columns` is the single figure
it shares with §17.5.2.2's (`a_hidden_column_is_left_out_of_a_fixed_table_too`).

**The note the row entry left, closed by measuring.** Ink was not spilling out of shortened boxes
into need of a clip. A spanning cell's words are measured across every column it stands on, gone ones
included — §17.5.5 refusing a re-layout on the strength of the value — and the cell is narrowed to the
standing columns only afterwards, so words that overflow were never sized to the shortened box in the
first place. The same happens to a box nothing collapsed: a line the breaker could not fit rides over the
box's edge, which is what the untold half of
`a_word_cut_in_two_paints_its_pieces_where_the_line_ends` measures for `overflow-wrap: normal`. Held now
by `a_cell_shortened_by_a_collapsed_column_keeps_the_words_it_was_broken_for`, which finds the same ink,
moved none, in a collapsed table and in its nothing-collapsed twin, and the box's `painted` extent still
reaching past the box for the click and the scroll size to follow. What §17.5.3 does ask to be cut — the
border and background of a cell reaching into a gone row or column — is drawn from the box, and that box
is already the shortened one.

Verified by 12 new tests, 239 layout and 823 workspace, fmt clean, and by mutation. A row's own height
dropped from the pass that measures fails one test and dropped from the pass that measures nothing fails
another, those being two lines of `tally_rows` that no single test can reach both. The distribution
switched off fails 5, handing out the whole told height instead of the remainder fails 6, sharing among
the rows written rather than the rows stacked fails 1, promising a share to rows that were never measured
fails 4, reading a table's height as a measurement rather than a minimum fails 1, a fixed grid that never
collapses its columns fails 1, a height handed down from a row group fails 10, and a grid that never
gives a column back fails 9, the ink test among them.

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

**Layout** (`crates/frits-layout/src/flow.rs`). The column layer takes a visibility beside its width,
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
with hiding a collapsed cell's border, when that commit's frits-paint half is tests alone and the test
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

**Layout** (`crates/frits-layout/src/flow.rs`). `is_collapsed_row` asks the *row*, not the part the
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
leave a line down the table where it stood. `crates/frits-paint/src/list.rs` took tests for this and no
behaviour (`a_collapsed_cell_paints_as_a_hidden_one`, which compares fills); the edges are held two
entries up, in `3`.

Left undone when this was written and since taken up in `c`: `visibility: collapse` on `<col>` and
`<colgroup>`, which was expected to need a column genuinely taken out of the grid and the table
re-measured, and turned out to need the grid left exactly as it was and the column's own room handed
back after it had been measured. `2` has since taken up the two that were left: a table's height is
handed down to its rows now, and the ink clipping asked for above turned out to be nothing to clip.

Verified by 216 layout tests then, and by mutation: switching off the row collapse, the group
collapse, and the reaching-row interaction each fails the tests written for it.
