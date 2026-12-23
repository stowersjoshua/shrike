//! Compares scenes with the accepted pictures in `tests/golden`.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};
use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::{Job, root, say, scene};

pub fn run(arguments: &[String]) -> Result<ExitCode> {
    let accept = arguments.iter().any(|argument| argument == "--accept");
    let wanted: Vec<_> = arguments.iter().filter(|a| !a.starts_with("--")).collect();
    let known = scene::names(&root())?;
    if let Some(unknown) = wanted.iter().find(|name| !known.contains(name)) {
        bail!("there is no scene {unknown}");
    }
    let names: Vec<_> =
        known.into_iter().filter(|name| wanted.is_empty() || wanted.contains(&name)).collect();
    let results = draw_all(&names);
    let mut failed = 0;
    for (name, result) in names.iter().zip(results) {
        let verdict = result.and_then(|job| check(name, &job, accept));
        match verdict {
            Ok(text) => say(&format!("{name}: {text}")),
            Err(error) => {
                failed += 1;
                say(&format!("{name}: FAILED: {error:#}"));
            }
        }
    }
    if failed > 0 {
        say(&format!(
            "\n{failed} of {} scenes differ. Look at the pictures in target/shots/golden; if the \
             change is intended, run `cargo xtask golden --accept`.",
            names.len()
        ));
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// Draws all scenes, several at a time, and returns them in order.
fn draw_all(names: &[String]) -> Vec<Result<Job>> {
    let workers =
        std::thread::available_parallelism().map_or(2, |n| (n.get() * 3 / 5).clamp(1, 12));
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(name) = names.get(at) else { break };
                    let out = root().join(format!("target/shots/golden/{name}.png"));
                    let job = Job::new(name, out);
                    let result = job.run().and_then(|complaints| match complaints.first() {
                        // The picture may be right all the same, but only by luck.
                        Some(first) => bail!("GTK complained {} times: {first}", complaints.len()),
                        None => Ok(job),
                    });
                    done.lock().unwrap_or_else(|e| e.into_inner()).push((at, result));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}

fn check(name: &str, job: &Job, accept: bool) -> Result<String> {
    let golden = root().join("tests/golden").join(name);
    let (picture, text) = (golden.with_extension("png"), golden.with_extension("txt"));
    let new_text = std::fs::read_to_string(job.out.with_extension("txt"))?;
    let difference = if picture.exists() && text.exists() {
        let changed = pixels(&picture, &job.out)?;
        let lines = first_change(&std::fs::read_to_string(&text)?, &new_text);
        match (changed, lines) {
            (0, None) => return Ok("same".into()),
            (0, Some(line)) => format!("the picture is the same, but the text differs: {line}"),
            (n, None) => format!("{n} pixels differ, see {name}.diff.png"),
            (n, Some(line)) => format!("{n} pixels differ, see {name}.diff.png; text: {line}"),
        }
    } else {
        "new scene, not accepted yet".into()
    };
    if accept {
        std::fs::copy(&job.out, &picture)?;
        std::fs::write(&text, new_text)?;
        return Ok(format!("accepted ({difference})"));
    }
    bail!(difference)
}

fn first_change(old: &str, new: &str) -> Option<String> {
    if old == new {
        return None;
    }
    let (mut old, mut new) = (old.lines(), new.lines());
    loop {
        match (old.next(), new.next()) {
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return Some("line endings".into()),
            (a, b) => {
                let (a, b) = (a.unwrap_or("nothing").trim(), b.unwrap_or("nothing").trim());
                return Some(format!("was `{a}`, is `{b}`"));
            }
        }
    }
}

/// Counts the pixels that differ and draws them in red over a pale copy.
fn pixels(old: &Path, new: &Path) -> Result<usize> {
    if std::fs::read(old)? == std::fs::read(new)? {
        return Ok(0);
    }
    let read = |path: &Path| -> Result<(i32, i32, Vec<u8>)> {
        let texture = gdk::Texture::from_filename(path)
            .with_context(|| format!("{} is not a picture", path.display()))?;
        let (width, height) = (texture.width(), texture.height());
        let stride = usize::try_from(width)? * 4;
        let mut data = vec![0; stride * usize::try_from(height)?];
        texture.download(&mut data, stride);
        Ok((width, height, data))
    };
    let (old, new_picture) = (read(old)?, read(new)?);
    if (old.0, old.1) != (new_picture.0, new_picture.1) {
        bail!("the size was {}x{}, is {}x{}", old.0, old.1, new_picture.0, new_picture.1);
    }
    let (width, height, mut data) = new_picture;
    let mut changed = 0;
    for (new, old) in data.as_chunks_mut::<4>().0.iter_mut().zip(old.2.as_chunks::<4>().0) {
        if new == old {
            for channel in &mut new[..3] {
                *channel = 170 + *channel / 3;
            }
        } else {
            changed += 1;
            *new = [0, 0, 255, 255];
        }
    }
    let stride = usize::try_from(width)? * 4;
    let bytes = glib::Bytes::from_owned(data);
    let format = gdk::MemoryFormat::B8g8r8a8Premultiplied;
    let picture = gdk::MemoryTexture::new(width, height, format, &bytes, stride);
    picture.save_to_png(new.with_extension("diff.png"))?;
    Ok(changed)
}
