# Rows for screen readers without widgets

**Decision.** Below the canvas of the Gantt is a tree, and in it one item for each visible row. They are small
objects that implement `gtk::Accessible` but are no widgets. The rows are made when an assistive technology
asks for them, and renewed only when it asks again. Only the row with the cursor is reported right away.

**Why.** Measured with GTK 4.24 in a release build with 39 visible rows: reading all of them after a scroll
takes about 0.1 ms, while a widget per row takes 0.2 to 0.4 ms in every frame that scrolls, for everybody.
When nobody asks, a scroll costs less than a microsecond.

**Consequences.** Only visible rows can be walked through. Their position and the number of all rows are
reported, and moving the cursor brings the others into view. Rows have no actions of their own: keys work on
the row with the cursor. At most 100 rows that the cursor passed are kept while nobody asks.

**Enforced by** `crates/ui-gantt/src/tests/spoken.rs`, which reads the rows over a real accessibility bus, and
`rows_for_screen_readers_are_cheap` in `crates/ui-gantt/src/tests/speed.rs`.
