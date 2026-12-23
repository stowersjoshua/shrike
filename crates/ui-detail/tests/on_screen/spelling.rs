//! Wrong words in everything that is written in the pane and in the dialog for a new task.

use gtk::glib::translate::IntoGlib;

use super::*;

const TASK: TaskId = tasks::SHORELINE_DRIFT;

/// The words that are marked in this field.
fn marked(field: &impl IsA<gtk::Widget>) -> Vec<String> {
    let mut found = Vec::new();
    walk(field.upcast_ref(), &mut |widget| {
        let parts = ui_kit::describe::parts(widget).into_iter();
        found.extend(parts.filter(|part| part.kind == "misspelled").map(|part| part.label));
    });
    found
}

async fn until_marked(field: &impl IsA<gtk::Widget>, words: &[&str]) {
    until(&format!("{words:?} are marked"), || marked(field) == words).await;
}

/// The widget in a field that takes the keys.
fn inside(field: &gtk::Widget) -> gtk::Widget {
    let entry = field.downcast_ref::<gtk::Entry>().and_then(|entry| entry.delegate());
    entry.map_or_else(|| field.clone(), |entry| entry.upcast())
}

fn put_cursor(field: &gtk::Widget, place: i32) {
    if let Some(view) = field.downcast_ref::<gtk::TextView>() {
        view.buffer().place_cursor(&view.buffer().iter_at_offset(place));
    } else {
        field.downcast_ref::<gtk::Text>().unwrap().set_position(place);
    }
}

/// Opens the menu of the word at the cursor as the key for menus does.
async fn open_menu(field: &gtk::Widget) -> gtk::PopoverMenu {
    let controllers = field.observe_controllers();
    let took = (0..controllers.n_items())
        .filter_map(|at| controllers.item(at).and_downcast::<gtk::EventControllerKey>())
        .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .any(|keys| {
            let key = gdk::Key::Menu.into_glib();
            let none = gdk::ModifierType::empty();
            keys.emit_by_name::<bool>("key-pressed", &[&key, &0_u32, &none])
        });
    assert!(took, "the menu of the word");
    let menu = || {
        let mut found = None;
        walk(field, &mut |widget| {
            let menu = widget.downcast_ref::<gtk::PopoverMenu>();
            found = menu.filter(|menu| menu.is_mapped()).cloned().or(found.take());
        });
        found
    };
    until("the menu is open", || menu().is_some()).await;
    menu().unwrap()
}

/// What can be chosen, from top to bottom.
fn entries(menu: &gtk::PopoverMenu) -> Vec<String> {
    let mut found = Vec::new();
    walk(menu.upcast_ref(), &mut |widget| {
        if let Some(label) = widget.downcast_ref::<gtk::Label>()
            && !label.text().is_empty()
        {
            found.push(label.text().to_string());
        }
    });
    found
}

/// Chooses a correction and closes the menu, as a click does.
fn choose_word(menu: &gtk::PopoverMenu, word: &str) {
    assert!(entries(menu).contains(&word.to_owned()), "{:?}", entries(menu));
    menu.activate_action("spelling.correct", Some(&word.to_variant())).unwrap();
    menu.popdown();
}

#[test]
fn cap_spelling__marked_in_every_text_but_not_saved_or_drafted() {
    let name = "spelling::cap_spelling__marked_in_every_text_but_not_saved_or_drafted";
    on_screen(name, |stage| async move {
        stage.open(TASK).await;
        let before = stage.detail(TASK).await;
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        let original = text(&editor);
        editor.buffer().begin_user_action();
        editor.buffer().insert(&mut editor.buffer().start_iter(), "Teh bouys. ");
        editor.buffer().end_user_action();
        let comment = stage.get::<gtk::TextView>("detail-comment");
        add(&comment, "Recieve teh ");
        let subtask = stage.get::<gtk::Entry>("detail-add-subtask");
        subtask.set_text("A bouy");
        until_marked(&editor, &["Teh", "bouys"]).await;
        until_marked(&comment, &["Recieve", "teh"]).await;
        until_marked(&subtask, &["bouy"]).await;
        pause().await;

        let drafts = stage.again();
        drafts.open(TASK).await;
        let comment = drafts.get::<gtk::TextView>("detail-comment");
        let editor = || drafts.get::<gtk::TextView>("detail-description-editor");
        until("the drafts are back", || {
            text(&comment) == "Recieve teh " && text(&editor()).starts_with("Teh bouys. ")
        })
        .await;
        until_marked(&comment, &["Recieve", "teh"]).await;
        until_marked(&editor(), &["Teh", "bouys"]).await;
        drafts.click("detail-comment-send");
        drafts.click("detail-description-save");
        pause().await;
        let after = drafts.detail(TASK).await;
        let sent: Vec<_> = after.comments.iter().map(|comment| &comment.markup).collect();
        assert!(sent.iter().any(|markup| markup.trim_end() == "Recieve teh"), "{sent:?}");
        let document = |source: &str| RichText::from(&Document::parse(source));
        assert_eq!(document(&after.description).text, format!("Teh bouys. {original}"));
        let tags = |source: &str| source.matches('<').count();
        assert_eq!(tags(&after.description), tags(&normal(&before.description)));
    });
}

#[test]
fn cap_spelling__marked_words_stay_in_place_while_the_text_changes() {
    let name = "spelling::cap_spelling__marked_words_stay_in_place_while_the_text_changes";
    on_screen(name, |stage| async move {
        let clock = Clock::fixed();
        let options = Options { latency: Duration::from_millis(150), ..Options::default() };
        stage.window.destroy();
        let stage = Stage::new(DemoBackend::with(DataSet::new(&clock), clock, options));
        stage.open(TASK).await;
        let view = stage.get::<gtk::TextView>("detail-comment");
        let buffer = view.buffer();
        add(&view, "One bouy and teh other ");
        // The answer is on its way when the text moves.
        glib::timeout_future(Duration::from_millis(350)).await;
        assert_eq!(marked(&view), [""; 0], "not answered yet");
        buffer.insert(&mut buffer.start_iter(), "Größe 🚢 ");
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(800) {
            let words = marked(&view);
            assert!(words.iter().all(|word| ["bouy", "teh"].contains(&word.as_str())), "{words:?}");
            glib::timeout_future(Duration::from_millis(5)).await;
        }
        assert_eq!(marked(&view), ["bouy", "teh"]);
        // At once, before anything is checked again.
        buffer.delete(&mut buffer.start_iter(), &mut buffer.iter_at_offset(8));
        assert_eq!(marked(&view), ["bouy", "teh"]);
    });
}

#[test]
fn cap_spelling__marked_is_only_what_the_cursor_has_left() {
    let name = "spelling::cap_spelling__marked_is_only_what_the_cursor_has_left";
    on_screen(name, |stage| async move {
        stage.open(TASK).await;
        let view = stage.get::<gtk::TextView>("detail-comment");
        view.grab_focus();
        let buffer = view.buffer();
        for text in ["one ", "teh ", "bo", "uy"] {
            buffer.insert_interactive_at_cursor(text, true);
        }
        until_marked(&view, &["teh"]).await;
        pause().await;
        assert_eq!(marked(&view), ["teh"], "the last word is not finished");
        buffer.insert_interactive_at_cursor(" ", true);
        until_marked(&view, &["teh", "bouy"]).await;
        // Going back to it is not writing.
        put_cursor(view.upcast_ref(), 10);
        pause().await;
        assert_eq!(marked(&view), ["teh", "bouy"]);
    });
}

#[test]
fn cap_spelling__marked_are_no_codes_addresses_and_names() {
    let name = "spelling::cap_spelling__marked_are_no_codes_addresses_and_names";
    on_screen(name, |stage| async move {
        let source = "<b>teh</b> <code>bouy</code> https://bouys.example.org/teh recieve@example.org \
            teh_bouy bouy2 TEH <i>recieve</i>";
        let edit = Edit::SetDescription(TASK, source.to_owned());
        stage.backend.colleague(people::THEO, &edit).unwrap();
        stage.open(TASK).await;
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        until("the text", || text(&editor).starts_with("teh")).await;
        until_marked(&editor, &["teh", "recieve"]).await;
    });
}

#[test]
fn cap_spelling__corrected_in_the_description_keeps_its_style() {
    let name = "spelling::cap_spelling__corrected_in_the_description_keeps_its_style";
    on_screen(name, |stage| async move {
        let source = "Move <b>teh</b> buoys";
        let edit = Edit::SetDescription(TASK, source.to_owned());
        stage.backend.colleague(people::THEO, &edit).unwrap();
        stage.open(TASK).await;
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        until_marked(&editor, &["teh"]).await;
        put_cursor(editor.upcast_ref(), 6);
        let menu = open_menu(editor.upcast_ref()).await;
        let offered = entries(&menu);
        assert_eq!(offered[..6], ["the", "tech", "tee", "tea", "eh", "Add to dictionary"]);
        assert!(offered.contains(&"Paste".to_owned()), "{offered:?}");
        choose_word(&menu, "the");
        assert_eq!(text(&editor), "Move the buoys");
        until_marked(&editor, &[]).await;
        editor.activate_action("text.undo", None).unwrap();
        assert_eq!(text(&editor), "Move teh buoys");
        until_marked(&editor, &["teh"]).await;
        editor.activate_action("text.redo", None).unwrap();
        assert_eq!(text(&editor), "Move the buoys");
        stage.click("detail-description-save");
        pause().await;
        let after = stage.detail(TASK).await.description;
        assert_eq!(normal(&after), normal("Move <b>the</b> buoys"));
    });
}

/// A heading or an item stays one although all of it is replaced, and so does each style.
#[test]
fn cap_spelling__corrected_words_keep_every_part_of_their_style() {
    let name = "spelling::cap_spelling__corrected_words_keep_every_part_of_their_style";
    on_screen(name, |stage| async move {
        for (source, wanted) in [
            ("<h2>teh</h2>", "<h2>the</h2>"),
            ("<ul><li>teh</li></ul>", "<ul><li>the</li></ul>"),
            ("t<b>eh</b> boat", "t<b>he</b> boat"),
            ("<b>t</b>eh boat", "<b>t</b>he boat"),
            ("🚢 <i>teh</i> boat", "🚢 <i>the</i> boat"),
        ] {
            let edit = Edit::SetDescription(TASK, source.to_owned());
            stage.backend.colleague(people::THEO, &edit).unwrap();
            let stage = stage.again();
            stage.open(TASK).await;
            stage.click("detail-edit-description");
            let editor = stage.get::<gtk::TextView>("detail-description-editor");
            until_marked(&editor, &["teh"]).await;
            let at = text(&editor).chars().position(|c| c == 't').unwrap();
            put_cursor(editor.upcast_ref(), i32::try_from(at).unwrap() + 1);
            choose_word(&open_menu(editor.upcast_ref()).await, "the");
            until_marked(&editor, &[]).await;
            stage.click("detail-description-save");
            pause().await;
            let after = stage.detail(TASK).await.description;
            assert_eq!(normal(&after), normal(wanted));
        }
    });
}

/// The word in a long text is still on screen after its menu was used.
#[test]
fn cap_spelling__corrected_words_stay_on_screen() {
    let name = "spelling::cap_spelling__corrected_words_stay_on_screen";
    on_screen(name, |stage| async move {
        let line = "<p>The survey boat moves the long line of buoys</p>";
        let source = [&line.repeat(60), "<p>teh middle</p>", &line.repeat(60)].concat();
        let edit = Edit::SetDescription(TASK, source);
        stage.backend.colleague(people::THEO, &edit).unwrap();
        stage.open(TASK).await;
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        editor.grab_focus();
        until_marked(&editor, &["teh"]).await;
        let scroller = editor.ancestor(gtk::ScrolledWindow::static_type());
        let scroller = scroller.and_downcast::<gtk::ScrolledWindow>().unwrap();
        let word = ui_kit::describe::parts(&editor)
            .into_iter()
            .find(|part| part.kind == "misspelled")
            .unwrap();
        let center = word.bounds.center();
        let place = editor.compute_point(&scroller, &center).unwrap();
        let scrolling = scroller.vadjustment();
        scrolling.set_value(scrolling.value() + f64::from(place.y()) - 200.0);
        pause().await;
        let before = scrolling.value();
        assert!(before > 400.0, "{before}");
        // The cursor is far away, at the end, and the pointer opens the menu.
        for choice in [None, Some("the")] {
            let controllers = editor.observe_controllers();
            let click = (0..controllers.n_items())
                .filter_map(|at| controllers.item(at).and_downcast::<gtk::GestureClick>())
                .find(|click| click.button() == gdk::BUTTON_SECONDARY)
                .unwrap();
            let (x, y) = (f64::from(center.x()), f64::from(center.y()));
            click.emit_by_name::<()>("pressed", &[&1, &x, &y]);
            let menu = || {
                let mut found = None;
                walk(editor.upcast_ref(), &mut |widget| {
                    let menu = widget.downcast_ref::<gtk::PopoverMenu>();
                    found = menu.filter(|menu| menu.is_mapped()).cloned().or(found.take());
                });
                found
            };
            until("the menu is open", || menu().is_some()).await;
            match choice {
                Some(word) => choose_word(&menu().unwrap(), word),
                None => menu().unwrap().popdown(),
            }
            pause().await;
            let after = scrolling.value();
            assert!((after - before).abs() < 30.0, "{before} and then {after}, {choice:?}");
        }
        assert!(text(&editor).contains("the middle"));
    });
}

#[test]
fn cap_spelling__marked_words_follow_a_line_that_becomes_code() {
    let name = "spelling::cap_spelling__marked_words_follow_a_line_that_becomes_code";
    on_screen(name, |stage| async move {
        let source = "<pre>let boat = 1</pre><p>boat teh bouy</p>".to_owned();
        stage.backend.colleague(people::THEO, &Edit::SetDescription(TASK, source)).unwrap();
        stage.open(TASK).await;
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        until_marked(&editor, &["teh", "bouy"]).await;
        let end = i32::try_from(text(&editor).find('\n').unwrap()).unwrap();
        let buffer = editor.buffer();
        buffer.delete(&mut buffer.iter_at_offset(end), &mut buffer.iter_at_offset(end + 1));
        until_marked(&editor, &[]).await;
    });
}

/// A dialog that is closed is gone, although a wrong word was drawn in it.
#[test]
fn cap_spelling__marked_fields_are_let_go() {
    let name = "spelling::cap_spelling__marked_fields_are_let_go";
    on_screen(name, |stage| async move {
        let context = &stage.context;
        let draft = Draft { folder: Some(folders::HARBOR_DRONE), ..Draft::default() };
        ui_detail::new_task(&stage.window, &context.data, &context.edits, draft, |_| {});
        until("the dialog", || stage.has("new-task-title", gtk::Widget::is_mapped)).await;
        let field = {
            let view = stage.get::<gtk::TextView>("new-task-description");
            add(&view, "teh boat ");
            until_marked(&view, &["teh"]).await;
            pause().await;
            view.downgrade()
        };
        let dialog = field.upgrade().and_then(|view| view.ancestor(adw::Dialog::static_type()));
        dialog.and_downcast::<adw::Dialog>().unwrap().force_close();
        until("the field is gone", || field.upgrade().is_none()).await;
    });
}

#[test]
fn cap_spelling__corrected_in_every_other_field_is_one_step() {
    let name = "spelling::cap_spelling__corrected_in_every_other_field_is_one_step";
    on_screen(name, |stage| async move {
        stage.open(TASK).await;
        let correct = async |id: &str| {
            let field = stage.get::<gtk::Widget>(id);
            let words = || match field.downcast_ref::<gtk::TextView>() {
                Some(view) => text(view),
                None => field.downcast_ref::<gtk::Entry>().unwrap().text().to_string(),
            };
            let target = inside(&field);
            target.grab_focus();
            match field.downcast_ref::<gtk::TextView>() {
                Some(view) => view.buffer().set_text("Move teh boat"),
                None => field.downcast_ref::<gtk::Entry>().unwrap().set_text("Move teh boat"),
            }
            put_cursor(&target, 13);
            until_marked(&field, &["teh"]).await;
            put_cursor(&target, 6);
            let menu = open_menu(&target).await;
            choose_word(&menu, "the");
            assert_eq!(words(), "Move the boat", "{id}");
            until("the field has the keyboard again", || target.is_focus()).await;
            target.activate_action("text.undo", None).unwrap();
            assert_eq!(words(), "Move teh boat", "{id}");
            target.activate_action("text.redo", None).unwrap();
            assert_eq!(words(), "Move the boat", "{id}");
        };
        correct("detail-comment").await;
        correct("detail-add-subtask").await;
        correct("detail-title").await;
        let (context, folder) = (&stage.context, Some(folders::HARBOR_DRONE));
        let draft = Draft { folder, ..Draft::default() };
        ui_detail::new_task(&stage.window, &context.data, &context.edits, draft, |_| {});
        until("the dialog", || stage.has("new-task-title", gtk::Widget::is_mapped)).await;
        assert_eq!(stage.detail(TASK).await.task.title, "Move the boat", "saved like typing");
        correct("new-task-title").await;
        correct("new-task-description").await;
    });
}

#[test]
fn cap_spelling__learned_words_are_marked_nowhere() {
    let name = "spelling::cap_spelling__learned_words_are_marked_nowhere";
    on_screen(name, |stage| async move {
        stage.open(TASK).await;
        let comment = stage.get::<gtk::TextView>("detail-comment");
        let subtask = stage.get::<gtk::Entry>("detail-add-subtask");
        add(&comment, "Shoalbot and teh boat ");
        subtask.set_text("A shoalbot now");
        until_marked(&comment, &["Shoalbot", "teh"]).await;
        until_marked(&subtask, &["shoalbot"]).await;
        put_cursor(comment.upcast_ref(), 3);
        let menu = open_menu(comment.upcast_ref()).await;
        menu.activate_action("spelling.learn", None).unwrap();
        menu.popdown();
        until_marked(&comment, &["teh"]).await;
        until_marked(&subtask, &[]).await;
        let stage = stage.again();
        stage.open(TASK).await;
        until_marked(&stage.get::<gtk::TextView>("detail-comment"), &["teh"]).await;
    });
}

#[test]
fn cap_spelling__quiet_when_switched_off() {
    let name = "spelling::cap_spelling__quiet_when_switched_off";
    on_screen(name, |stage| async move {
        stage.open(TASK).await;
        let comment = stage.get::<gtk::TextView>("detail-comment");
        add(&comment, "One bouy ");
        until_marked(&comment, &["bouy"]).await;
        let spelling = stage.context.data.spelling().clone();
        spelling.set_on(false).await.unwrap();
        assert_eq!(marked(&comment), [""; 0]);
        add(&comment, "and teh other ");
        pause().await;
        assert_eq!(marked(&comment), [""; 0]);

        let stage = stage.again();
        stage.open(TASK).await;
        let comment = stage.get::<gtk::TextView>("detail-comment");
        until("the draft is back", || !text(&comment).is_empty()).await;
        pause().await;
        assert_eq!(marked(&comment), [""; 0], "it stays off");
        stage.context.data.spelling().set_on(true).await.unwrap();
        until_marked(&comment, &["bouy", "teh"]).await;
    });
}

/// How long this thread has been working. Time on the clock says little on a busy computer.
fn worked() -> Duration {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    Duration::from_nanos(text.split_whitespace().next().unwrap().parse().unwrap())
}

/// What it costs the main thread to check 200 kB, where every paragraph has a wrong word.
#[test]
#[ignore = "a measurement; run it in release"]
fn speed_with_a_long_text() {
    on_screen("spelling::speed_with_a_long_text", |stage| async move {
        const PARAGRAPHS: usize = 3500;
        const KEYS: u32 = 30;
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let line = "<p>The survey boat moves teh long line of buoys at <b>low</b> water</p>";
        let edit = Edit::SetDescription(TASK, line.repeat(PARAGRAPHS));
        stage.backend.colleague(people::THEO, &edit).unwrap();
        stage.open(TASK).await;
        stage.click("detail-edit-description");
        let editor = stage.get::<gtk::TextView>("detail-description-editor");
        editor.grab_focus();
        until_so_many(&editor, PARAGRAPHS).await;
        println!("measured are {} characters", editor.buffer().char_count());

        let spelling = stage.context.data.spelling().clone();
        let drawing = Rc::new(Cell::new(Duration::ZERO));
        let clock = stage.window.frame_clock().unwrap();
        let begun = Rc::new(Cell::new(Duration::ZERO));
        clock.connect_before_paint({
            let begun = begun.clone();
            move |_| begun.set(worked())
        });
        clock.connect_after_paint({
            let drawing = drawing.clone();
            move |_| drawing.set(drawing.get() + worked().saturating_sub(begun.get()))
        });
        for is_on in [false, true] {
            spelling.set_on(is_on).await.unwrap();
            until_so_many(&editor, if is_on { PARAGRAPHS } else { 0 }).await;
            let state = if is_on { "with" } else { "without" };
            let (mut typing, mut frames) = (Duration::ZERO, 0);
            drawing.set(Duration::ZERO);
            for at in 0..KEYS {
                let before = worked();
                let key = if at % 5 == 4 { " " } else { "e" };
                editor.buffer().insert_interactive_at_cursor(key, true);
                typing += worked() - before;
                let last = clock.frame_counter();
                until("it is drawn", || clock.frame_counter() > last + 1).await;
                frames += clock.frame_counter() - last;
            }
            println!(
                "measured {state} the check: a key {:.2} ms, a frame {:.2} ms",
                ms(typing / KEYS),
                ms(drawing.get()) / frames as f64
            );
        }
        // Checking all of it, apart from what is drawn meanwhile. First the same without it.
        spelling.set_on(false).await.unwrap();
        glib::timeout_future(Duration::from_millis(200)).await;
        for is_on in [false, true] {
            let mut steps = Vec::new();
            let mut last = (worked(), drawing.get());
            spelling.set_on(is_on).await.unwrap();
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(2500) {
                glib::timeout_future(Duration::from_millis(1)).await;
                let now = (worked(), drawing.get());
                steps.push((now.0 - last.0).saturating_sub(now.1 - last.1));
                last = now;
            }
            steps.sort();
            println!(
                "measured 2.5 s {} checking everything: {:.1} ms of work, the longest {:.1?}",
                if is_on { "with" } else { "without" },
                ms(steps.iter().sum()),
                &steps[steps.len() - 4..]
            );
        }
        assert_eq!(marked(&editor).len(), PARAGRAPHS, "that was not all");
    });
}

/// Asks rarely, because looking for thousands of marks takes long.
async fn until_so_many(field: &gtk::TextView, count: usize) {
    for _ in 0..40 {
        if marked(field).len() == count {
            return;
        }
        glib::timeout_future(Duration::from_millis(700)).await;
    }
    panic!("not {count} marks but {}", marked(field).len());
}
