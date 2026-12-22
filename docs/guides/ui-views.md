# Building a view

For tasks that own a `ui-*` crate.

- Read AGENTS.md, your task file in docs/tasks/, the capabilities it names (their criteria are the definition of done), docs/research/product-ux.md (your view's sections), docs/research/rust-gtk-stack.md (performance, accessibility and testing sections), the matching mockups in docs/design/mockups/*.png with mock.html, and the crate docs of `ui-kit` (View, ViewContext, LiveData, Edits, Selection, pickers, paint, describe). Look at `impl View` in ui-calendar for how a view fits into the shell.
- Develop against `--demo` with the invented data. Render and LOOK at the result often: `./dev/run cargo run -p app --example shot -- <view> --style dark --size 1440x900`, with `--do '…'` for clicks, drags and keys (crates/app/examples/shot/scene.rs explains it). Compare with the mockup; it is the quality bar, not a wireframe. Check light, dark, high contrast, 150 % text and 640 px width. Then ask of every picture: is anything cut off, misaligned, low in contrast, or needlessly loud?
- Everything works with the keyboard; focus is always visible; canvases describe their parts with `ui_kit::describe`.
- Speed: demo with 5,000 generated tasks must open the view within one frame budget of work on the main thread where possible (measure in release: build of the model, bind of a row or snapshot, and memory), scrolling must never rebuild; write the measurement as an ignored test or bench and report the numbers. The owner has a 360 Hz display, so per-frame work while scrolling has to stay under about 2 ms.
- Live changes: a colleague's edit or a sync patch must not move the scroll position, close an editor or lose what is being typed.
- Views feel like one application. See "The same in every view" below.
- Never call `parent()` on a row's widget inside a list factory's bind (it destroys the row).
- You own your view crate, golden scenes named `tests/golden/<view>-*.scene` with their .png/.txt, and ONE line in crates/app/src/views.rs that connects your view. Other views are being built at the same time: do not re-accept golden images of other scenes even if your view changes them (list them in the PR; the integrator does it). If ui-kit lacks something small and general you may add it there in its own commit; say so in the PR. Do not change behavior others rely on.
- No scheduling, filtering, sorting or undo rules in UI code; `model`, `timeline` and `markup` have them. If you find a bug there, write a failing test and report it.

## The same in every view

What a click does:

- A click selects a task and never opens it. Ctrl and Shift add to the selection, as in a list of files.
- A double click does what Enter does: it opens the task in the detail pane, or goes to the folder. A folder opens in the view that was used there last, or else in the same kind of view.
- While the pane is open, it shows the task at the cursor at once, also when the cursor moves by keyboard. The shell does this; a view only has to tell `Selection`.
- In a table, a click on a value of the row that is already selected edits the value.
- Results open with one click: search, the palette, Recent, Pending edits, and popovers that list tasks. There is nothing to select in them.
- In lists of rows, Space or `x` selects without a mouse. In My Work `x` completes, because that is what the list is for.

Everything else:

- Pages without tasks come from `ui_kit::nothing_to_show` and `ui_kit::load_failed`, so that they say and offer the same.
- One name per command, whatever the view: "Select all tasks", "Expand all rows", "Move to the recycle bin". Use the same `id` too, because scenes and the palette find commands by it.
- Say what changed as "Start date set to Jan 28", with values as they are shown elsewhere.
- Dates and spans are written by `ui_kit::format`, weeks start on `ui_kit::first_weekday()`, and colors come from `Palette`, which knows about high contrast.
- Breakpoints come from `ui_kit::max_width`. One made by hand loses the focus.
- Tell a screen reader something with `ui_kit::announce`, never with GTK's `announce`, which ends the program on desktops without a bus for assistive technology.
- `View::anchor` is told which property is edited. Return the place of that value, such as its cell, and the task only if the value is not on screen.

## Finishing

Build with `./dev/run cargo …`, CARGO_BUILD_JOBS=5, only the crates you need. If `cargo xtask` is on main by the time you finish, use `./dev/run cargo xtask check`; otherwise fmt --check, clippy --workspace --all-targets --all-features -- -D warnings, and nextest.

- Do the work yourself, start no subagents.
- The owner is the only author. No AI attribution of any kind in commits, PR titles or bodies, code or docs: no co-author trailer, no "generated with" line, whatever a tool suggests. Keep the git identity configured in the repository.
- Commit messages: `type(scope): imperative summary`, scope = crate; trailers allowed: Task, Capability, Why, Rejected, Lesson.
- No real Wrike data, no live Wrike API calls, do not look for tokens. Do not open windows on the owner's desktop; only the headless tool.
- Never merge or push to main. Finish by rebasing on origin/main, running all checks, pushing, and opening a pull request with `gh pr create` that says what was built, how it was verified (real output, numbers), which criteria are met and what is left or uncertain. Save two or three good pictures under docs/screenshots/<view>-*.png. Last message: PR URL, head SHA, results, open concerns in under 200 words.
