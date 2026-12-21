# Product and UX research

Checked 2026-12-21 against the help centre and API v4 reference. Test claims marked *inferred* or *unverified* in a sandbox. Unlinked design advice is our proposal.

## 1. Wrike feature inventory

### Navigation and views
- **Hierarchy:** spaces contain folders and projects, which contain tasks and subtasks. An item can live in several places and [appears under each one](https://help.wrike.com/hc/en-us/articles/360005778794). Model it as a graph, not a tree.
- **Subtasks** can have [several parents](https://help.wrike.com/hc/en-us/articles/1500005217842). The parent's folder shows only as an inherited ["ghost" tag](https://help.wrike.com/hc/en-us/articles/1500005121081).
- **Sidebar:** [Inbox, search, Created by me, Starred, pinned items, spaces](https://help.wrike.com/hc/en-us/articles/9602073149079). [Stars are private](https://help.wrike.com/hc/en-us/articles/115005179609).
- **My To-Do:** [assigned tasks, manual additions and file approvals awaiting you](https://help.wrike.com/hc/en-us/articles/1500005120281).
- **Saved views:** [public or personal, each with its own filters, fields and sorting](https://help.wrike.com/hc/en-us/articles/360056639873).

### Table
- **Editing:** cells edit inline, paste, and [fill down](https://help.wrike.com/hc/en-us/articles/1500005126681): one value repeats, number and date sequences continue, mixed text cycles. Rolled-up columns are read-only.
- **Grouping:** covers [first-level items only](https://help.wrike.com/hc/en-us/articles/23627106993943); counts exclude subitems. Dragging between groups changes that field.
- **Reordering** requires [priority sort](https://help.wrike.com/hc/en-us/articles/1500005225002). Priority order is [shared with everyone](https://help.wrike.com/hc/en-us/articles/1500005225062).
- **Bulk edit:** [up to 1,000 items](https://help.wrike.com/hc/en-us/articles/209603889). Date shifts skip time off and move dependents.

### Board
- **Columns** are statuses of one workflow, or a [select custom field; swimlanes group by assignee or custom field](https://help.wrike.com/hc/en-us/articles/115000193205). The board's workflow [may differ from the folder's](https://help.wrike.com/hc/en-us/articles/1500005126781).
- **WIP limits:** none found in the help centre.
- **Depth:** only the [first subtask level](https://help.wrike.com/hc/en-us/articles/1500005225062) is shown.
- **Card fields:** name, assignees, due date and subitems, plus optional [cover, days in status, location, author, ID, dates, effort and custom fields](https://help.wrike.com/hc/en-us/articles/23603674737303).
- **Drag rules:** dragging allows only [transitions the workflow suggests](https://help.wrike.com/hc/en-us/articles/1500005122401), even in flexible workflows. Missing [required fields](https://help.wrike.com/hc/en-us/articles/34888674051090) block the change, including through the API.
- **API gap:** the [workflow response](https://developers.wrike.com/reference/getworkflowsempty) lists statuses but no transitions or required fields. We must handle rejections, not predict them.

### Gantt
| Area | Rule |
|---|---|
| Move and resize | [Drag the bar or an edge; duration is also editable, including "0.5d"](https://help.wrike.com/hc/en-us/articles/209604209) |
| Weekends | [Working days only by default: three days from Friday ends Tuesday](https://help.wrike.com/hc/en-us/articles/1500005225162). A move keeps *working* duration, so the calendar span grows (*inferred*). Landing on a non-working day is undocumented. |
| Calendar used | [Assignee's schedule if assigned, otherwise the task's](https://help.wrike.com/hc/en-us/articles/30965776592919) |
| Auto-reschedule | [Future active tasks move forward only when *all* assignees are off; duration is kept](https://help.wrike.com/hc/en-us/articles/1500005120961). Admins can [disable this](https://help.wrike.com/hc/en-us/articles/1500005120981); dependencies still cascade. |
| Date edits | [Changing duration moves the due date. Clearing the start makes a milestone. Clearing the due date unschedules. Maximum 1,095 days](https://help.wrike.com/hc/en-us/articles/1500005217782) |
| Create link | [Drag from an end dot to another bar's end, or type `9SS+2d`; a bare number means FS](https://help.wrike.com/hc/en-us/articles/1500005225242). Cancelled and deferred tasks cannot be linked; completed ones only as predecessors. |
| Edit link | [Table only; the timeline can only delete and recreate](https://help.wrike.com/hc/en-us/articles/1500005126921) |
| Lag | [Table only, in days; dragging never adds lag](https://help.wrike.com/hc/en-us/articles/1500005126941). The API uses [minutes, negative for lead](https://developers.wrike.com/reference/posttaskssingledependencies). |
| Dependents | [Active dependents move; completed, cancelled and deferred ones do not. With SS and FF together, only FF applies](https://help.wrike.com/hc/en-us/articles/209604229) |
| Constraints | [Scheduling a successor later than required silently adds a "start no earlier than" constraint](https://help.wrike.com/hc/en-us/articles/209604249) |
| Shift-drag | [Moves the whole active chain, milestones included, keeping gaps](https://help.wrike.com/hc/en-us/articles/1500005126961) |
| Milestones | [Due date only](https://help.wrike.com/hc/en-us/articles/209603689). They [stay put in normal cascades; the conflicting link turns red](https://help.wrike.com/hc/en-us/articles/1500005225262). |
| Parent dates | [Independent by default; optional roll-up uses earliest start and latest due](https://help.wrike.com/hc/en-us/articles/360009420853) |
| Alignment prompt | [Offers to expand a parent, or shift subtasks when the parent moves with its duration unchanged](https://help.wrike.com/hc/en-us/articles/115005055469). Dependencies, multiple parents and completed items limit it. |
| Project bars | Sources conflict. [One article](https://help.wrike.com/hc/en-us/articles/1500005217702) uses the project's own dates; the [newer one](https://help.wrike.com/hc/en-us/articles/210323585) always spans the tasks. |
| Project links | [Separate from task links; dependent projects do not move](https://help.wrike.com/hc/en-us/articles/39231246560274) |
| Critical path | [Latest task plus linked tasks with no slack; total and free float columns](https://help.wrike.com/hc/en-us/articles/209604189) |
| Baseline | [One per item: start, due, duration, variance; overwriting cannot be undone](https://help.wrike.com/hc/en-us/articles/36424453240594) |
| Zoom | [Years, quarters, months, weeks, days](https://help.wrike.com/hc/en-us/articles/210323605) |
| Sort and group | [Projects default to cascade order, folders to manual](https://help.wrike.com/hc/en-us/articles/115005814269); [group by field or flatten](https://help.wrike.com/hc/en-us/articles/30466974123538) |
| Unscheduled | [Listed in the table; drag across the empty row to schedule](https://help.wrike.com/hc/en-us/articles/1500005225102) |
| Undo | [30 steps, lost on refresh or folder change; undo may notify people again](https://help.wrike.com/hc/en-us/articles/1500005225182) |

The Gantt articles do not describe editing progress on bars.

### Calendar and workload
- **Calendar view** covers [one location, from week to multi-year; click previews, double-click opens](https://help.wrike.com/hc/en-us/articles/8365634599575). [Dragging reschedules everywhere](https://help.wrike.com/hc/en-us/articles/360002559193).
- **Workload** shows [allocation per person by day, week or month; red is over capacity, eight hours by default](https://help.wrike.com/hc/en-us/articles/360010835433). It depends on effort ([Basic, Daily and Flexible modes](https://help.wrike.com/hc/en-us/articles/1500005128261)).

### Task detail and collaboration
- **Fields:** [title, locations, status, assignees, dates, importance, author, created date, ID, permalink, files, approvals, dependencies, description, comments](https://help.wrike.com/hc/en-us/articles/210323225). Also subitems, followers, sharing, item type, custom fields, effort, time and recurrence.
- **Comments:** [20,000 characters; clipboard images](https://help.wrike.com/hc/en-us/articles/210322825). The web allows [six minutes to edit](https://help.wrike.com/hc/en-us/articles/1500005121761), the [API five](https://developers.wrike.com/reference/putcommentssingle).
- **Mentions** [share the item, add a follower and notify immediately](https://help.wrike.com/hc/en-us/articles/209603269). The API needs [special markup](https://developers.wrike.com/docs/special-syntax).
- **Attachments:** [versions, compare, move, copy, preview](https://help.wrike.com/hc/en-us/articles/209603309).
- **Time:** [one running timer; starting another pauses it; or manual entries](https://help.wrike.com/hc/en-us/articles/209603089).
- **Approvals:** [all or any approver, due date, files, automatic finish](https://help.wrike.com/hc/en-us/articles/1500005219702).
- **Request forms:** [submission creates work, assigns it and can start approvals](https://help.wrike.com/hc/en-us/articles/1500005122521).
- **Recurrence:** [separate copies; editing one does not change others](https://help.wrike.com/hc/en-us/articles/1500005121021). New copies [omit custom field values and use the account calendar](https://help.wrike.com/hc/en-us/articles/209603769).
- **Inbox:** [assignments, mentions, approvals, completed FS predecessors; kept four weeks](https://help.wrike.com/hc/en-us/articles/210323705).

### Finding things
- **Search:** [Ctrl+K across tasks, projects, comments, custom fields and files](https://help.wrike.com/hc/en-us/articles/209602909).
- **Filters:** [match all or any, with nested groups](https://help.wrike.com/hc/en-us/articles/31307638625687); [relative dates mean calendar periods, and "is not" is supported](https://help.wrike.com/hc/en-us/articles/4802390266391).
- **Shortcuts:** [F2 enters cell controls, Ctrl+] indents, Alt+arrows expand or move rows](https://help.wrike.com/hc/en-us/articles/210322725). Date cells accept [`16`, `t`, `y`, `tom`](https://help.wrike.com/hc/en-us/articles/1500005225202).

### API limits that shape the UX
- [400 requests a minute](https://developers.wrike.com/docs/errors-api-reference-v4); bulk task updates take [100 IDs](https://developers.wrike.com/reference/puttasksmulti).
- [Webhooks need a public address](https://developers.wrike.com/docs/webhooks), so a desktop app must poll.
- When changing duration, [resend start and due or they are cleared](https://developers.wrike.com/reference/puttaskssingle). One day is 480 minutes.
- Constraints are absent from the task and dependency references. After any date write, refetch the affected chain; never treat our local cascade as the final answer.
- [Work schedules](https://developers.wrike.com/reference/getworkschedulesempty) and [personal time off](https://developers.wrike.com/reference/getuser_schedule_exclusionsempty) need `am…WorkSchedule` scopes. Without them, use Monday to Friday and say so.

## 2. Prioritised capabilities

**P0: stop using the web app daily**

| Capability | Acceptance test |
|---|---|
| Instant views | With 5,000 cached tasks and no network, any view shows content within 100 ms of the keypress. |
| Navigation | Every space, folder, local star and recent item is reachable by keyboard. |
| My Work | Lists every active task assigned to me, grouped overdue, today, this week, later, no date. |
| Table | 5,000 rows scroll without dropped frames; sort, group, choose columns, edit inline. |
| Board | Dragging changes status; a server rejection returns the card and explains why. |
| Gantt read | Bars, milestones, links and non-working days match Wrike for a reference project. |
| Gantt edit | Move, resize, link, unlink, lag; final dates equal the server's after refetch. |
| Task detail | Status, dates, assignees, importance, description, locations, subtasks, dependencies and custom fields are editable. |
| Comments | Read, post, reply and mention; a mention reaches the recipient's Wrike Inbox. |
| Create | A task with title, place, assignee and date takes one dialog and no mouse. |
| Search and filter | Cached titles filter within 50 ms; assignee, status, date and text filters combine. |
| Undo and offline | An edit made offline survives a restart, then syncs or shows a conflict; Ctrl+Z reverts it. |
| Token | A bad token is reported at entry; a good one goes in the system keyring. |

**P1**

| Capability | Acceptance test |
|---|---|
| Bulk edit | Changing 250 tasks shows progress and lists each failure. |
| Chain shift | Shift-drag keeps gaps and moves milestones. |
| Critical path and float | Matches a hand-calculated fixture; labelled as our calculation. |
| Parent roll-up | Toggling it through the [rollups endpoint](https://developers.wrike.com/reference/putfolderssinglerollups) matches Wrike. |
| Attachments | Upload, preview, download, and paste an image. |
| Time entries | Add, edit and delete; the total matches Wrike. |
| Local saved views | A named filter, grouping and sort survives restart. |
| Notifications | Each new assignment or mention raises one notification. |
| Calendar | Month and week views; dragging changes dates. |
| Full-text search | Finds a phrase in a cached description or comment. |

**P2**

| Capability | Acceptance test |
|---|---|
| Workload | Daily totals match Wrike for Basic and Daily effort. |
| Approvals | Shows approvers, files and state; can create and cancel. |
| Request forms | A supported form [submits](https://developers.wrike.com/reference/postrequest_formssinglesubmit); unsupported fields open the browser. |
| Local timer | Survives restart and creates one time entry on stop. |
| Local baseline | Captures dates and shows variance; labelled local. |
| Project links | Create and delete between two projects. |
| WIP limits | A full column warns but never blocks a drag. |

**Not possible through the public API**

The [API index](https://developers.wrike.com/llms.txt) lists no endpoint for these. Offer "Open in Wrike".

| Feature | Acceptance test for our fallback |
|---|---|
| Wrike Inbox and read state | Our feed is labelled "Activity", never "Inbox". |
| Wrike stars, pins, manual My To-Do entries | Local stars are labelled as local. |
| Saved views and Gantt snapshots | No control implies they sync. |
| Recurrence editing | Recurring tasks show a badge and a browser link. |
| Wrike's running timer | The local timer never claims to match it. |
| Approval decisions, proofing | "Review in Wrike" opens the item. |
| Reactions | No reaction control is shown. |
| Start constraints | A hint appears when a successor sits later than its links require. |

Whether Wrike's baseline fields are readable as custom fields is *unverified*; check before building local ones.

## 3. UX patterns to adopt

- **Local reads, optimistic writes.** Linear [reads locally and syncs in the background](https://linear.app/now/scaling-the-linear-sync-engine). Never put a spinner over cached content.
- **One command palette.** Linear's [Ctrl+K acts on the selection](https://linear.app/docs/select-issues). JetBrains combines [actions and content, and shows shortcuts](https://www.jetbrains.com/help/idea/mastering-keyboard-shortcuts.html). Do both; rank recent items first.
- **Recents popup.** JetBrains' [Ctrl+E](https://www.jetbrains.com/help/idea/reference-keymap-win-default.html) makes project switching two keystrokes.
- **Peek and select.** Linear uses Space to [peek](https://linear.app/docs/custom-views) and [X to select, J/K to move](https://linear.app/docs/select-issues). You keep your place in the list.
- **Date nudging.** Things moves dates by [a day or week from the keyboard](https://culturedcode.com/things/support/articles/2785159/).
- **Undo that prevents noise.** Hold ordinary edits for three seconds before sending. Undo inside that window sends nothing; later it sends a reverse edit, which may notify people. Save the queue to disk first.
- **Conflicts per field.** Different fields merge. For the same field, keep both and offer "Keep mine" or "Use theirs". Never overwrite a description silently.
- **Explained scheduling problems.** OmniPlan lists each violation [with its cause and a fix](https://support.omnigroup.com/documentation/omniplan/mac/4.3/en/resolving-violations). Do this, not just a red line.
- **Offline state.** One banner, a pending count, and a mark on unsent items.
- **Density.** Offer compact (28 px, default) and comfortable (36 px) rows.

**Gantt usability**
- Show start, due, duration and moved dependents live while dragging. Label that preview an estimate until the server confirms.
- Snap to working days at day and week zoom. Escape cancels.
- Offer popover lag and link-type editing on the line itself, which Wrike lacks.
- Before a later-than-required drag, say that Wrike will pin the start date; offer lag instead.
- Zoom around the pointer; keep dates and names fixed while scrolling.

## 4. GNOME and libadwaita guidance

### Layout
Use a location sidebar on the left ([NavigationSplitView or OverlaySplitView](https://gnome.pages.gitlab.gnome.org/libadwaita/doc/main/adaptive-layouts.html)) and task detail on the right as a [utility pane](https://developer.gnome.org/hig/patterns/containers/utility-panes.html), which the HIG says should overlap when space is short and toggle with F9. Nest two OverlaySplitViews so both can hide at any width.

niri's default presets are [one-third, one-half and two-thirds](https://niri-wm.github.io/niri/Configuration:-Layout.html) of the output: about 640, 960 and 1280 px on a 1920 px screen, less gaps. Avoid breakpoints at those values.

| Window width | Layout |
|---|---|
| 1200sp and up | Sidebar 240, content, detail 380 |
| 860–1199sp | Sidebar and content; detail overlays |
| 600–859sp | Content only; both panes overlay; Gantt table shows names only |
| Below 600sp | One pane at a time; detail fills the window |

- Use `sp` so large text triggers the narrower layout. A window with breakpoints [has no automatic minimum size](https://gnome.pages.gitlab.gnome.org/libadwaita/doc/main/adaptive-layouts.html); set 360 × 294, the HIG's [phone size](https://developer.gnome.org/hig/guidelines/adaptive.html).
- At 2560 px widen the timeline or table; cap description lines near 80 characters.
- Resizing must keep scroll position, selection and the timeline's centre date. Work without client decorations.

### Tables and appearance
- Use [GtkColumnView](https://docs.gtk.org/gtk4/class.ColumnView.html) with `.data-table`, and `.numeric` for dates and durations. Follow the HIG's [sort arrows](https://developer.gnome.org/hig/patterns/containers/list-column-views.html): down means natural order.
- Follow the system style by default, with [light, dark and system](https://developer.gnome.org/hig/guidelines/ui-styling.html) options.
- Use [accent variables](https://gnome.pages.gitlab.gnome.org/libadwaita/doc/main/css-variables.html) for selection and focus only, never for status. Custom drawing must follow accent, dark and high-contrast changes.
- Statuses need text or shape [as well as colour](https://developer.gnome.org/hig/guidelines/ui-styling.html). Show Wrike status colours as a small swatch, not coloured text.
- Use [toasts for events](https://developer.gnome.org/hig/patterns/feedback/toasts.html) such as Undo, and [banners for states](https://developer.gnome.org/hig/patterns/feedback/banners.html) such as offline.

### Accessibility
- Target 4.5:1 for text and [3:1 for bars, links and focus rings](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html).
- Every drag needs a [keyboard equivalent](https://developer.gnome.org/hig/guidelines/keyboard.html).
- A drawn canvas exposes nothing by itself. Make the Gantt's table the accessible version, with start, due, duration and links as columns. Give the canvas a name, visible focus and [announcements](https://docs.gtk.org/gtk4/method.Accessible.announce.html) such as "Design review, 3 to 7 March, two dependents moved". [Virtual accessible children](https://docs.gtk.org/gtk4/iface.Accessible.html) for bars can follow.
- Test with Orca, high contrast, 200% text and no mouse.

### Preferences and first run
- **First run:** one page with token instructions, a password row and "Connect". Validate, show the account name, then choose spaces to sync.
- Store the token through the Secret Service, never in a file or log. Tokens [grant access to all your Wrike data](https://help.wrike.com/hc/en-us/articles/210409445); say so.
- **Preferences:** Account, Sync, Appearance, Notifications, Scheduling; applied immediately.

## 5. Default keyboard map

Based on the [GNOME standard keys](https://developer.gnome.org/hig/reference/keyboard.html); GNOME [reserves Super and discourages new Alt shortcuts](https://developer.gnome.org/hig/guidelines/keyboard.html). Single letters work only when a list, board or timeline has focus.

| Keys | Command |
|---|---|
| Ctrl+K | Command palette |
| Ctrl+E | Recent items |
| Ctrl+F | Filter current view |
| Shift+Ctrl+F | Search everything |
| Ctrl+1 to Ctrl+5 | My Work, Table, Board, Gantt, Calendar |
| Alt+Left / Alt+Right / Alt+Up | Back, forward, parent |
| F9 / Shift+F9 | Toggle detail / sidebar |
| F6 | Next pane |
| Ctrl+N / Shift+Ctrl+N | New task / subtask |
| Ctrl+Z / Shift+Ctrl+Z | Undo / redo |
| Ctrl+D / Ctrl+R | Star locally / sync now |
| Shift+Ctrl+O | Open in Wrike |
| Shift+Ctrl+C | Copy link |
| Ctrl+, / Ctrl+? / F10 | Preferences / shortcuts / menu |
| J, K or arrows | Move focus |
| Enter / Space / F2 | Open / peek / edit cell |
| X / Shift+arrows / Ctrl+A | Select / extend / select all |
| S, A, D, P, L | Status, assignee, dates, importance, location |
| C, then Ctrl+Enter | Comment, send |
| Ctrl+] / Ctrl+[ | Indent / outdent |
| Delete | Move to recycle bin, with undo |

**Gantt, with a bar focused**

| Keys | Command |
|---|---|
| Ctrl+Left / Ctrl+Right | Move one working day |
| Shift+Ctrl+Left / Shift+Ctrl+Right | Change due date by one working day |
| Shift+D | Move whole chain by an entered amount |
| R | Link to… (search, type, lag) |
| T | Go to today |
| G | Go to selected bar |
| Ctrl++ / Ctrl+- / Ctrl+0 | Zoom in / out / fit |

**Palette-only commands:** convert to milestone, add or remove parent, duplicate, follow, log time, attach file, group, sort, columns, toggle critical path, weekends or completed, density, save view, export, review conflicts, pending edits, change token.

Date entry accepts `t`, `tom`, `16`, `+3d`, `fri` and ISO dates everywhere.

## 6. Open decisions and recommended defaults

| Decision | Default |
|---|---|
| Who decides final dates after a move? | Wrike. We preview, send only the user's edit, then refetch the chain. |
| Does an API date change cascade as in the web app? | Unverified; test first. If not, send the chain ourselves after confirmation. |
| Dropping onto a non-working day | Snap forward to the next working day. |
| Parent and child alignment | No prompt. Show a mismatch marker with "Expand parent". |
| Project bar span | Draw the task span, with the project's own dates as end ticks. |
| Unknown workflow transitions | Allow the drag; roll back on rejection. Whether the API enforces locked transitions is *unverified*. |
| Send delay | Three seconds for edits, five for comments, none for uploads. |
| Conflict policy | Merge different fields; ask only when the same field changed. |
| Polling | Every 30 seconds when focused, five minutes otherwise; back off on 429. |
| What to sync | Active work in chosen spaces, plus 90 days of completed items; the rest on demand. |
| Start screen | Last view used; My Work on first run. |
| Stars and saved views | Local only, with file export. |
| Notifications | Assignments and mentions only; comments off. |
| Sign-in | Permanent token first; add OAuth only if others will use the app. |
| Time off without permission to read schedules | Monday to Friday, with an editable local holiday list. |
| Name and icon | Our own; "unofficial client". |
