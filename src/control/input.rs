//! The control socket's window, input and clipboard requests. Input goes through the
//! driver's [`Input`], like the MCP tools', with logical positions unless a
//! screenshot is named.

use std::time::Duration;

use serde_json::Value;
use smithay::{
    backend::input::{Axis, ButtonState},
    input::pointer::CursorImageStatus,
    utils::{Logical, Point, Size},
};

use super::{Failure, Outcome, json, seconds};
use crate::{
    MouseButton, Selection, WindowId,
    agent::{InputError, Position, ScreenshotId},
    driver::{Driver, Input},
};

use super::protocol::{
    At, Button, ButtonArgs, ClickArgs, ClipboardRequest, ClipboardResult, CloseArgs, CloseResult,
    Direction, DragArgs, HoldKeyArgs, KeyArgs, MoveArgs, PointerArgs, PointerResult, ResizeArgs,
    ResizeResult, ScrollArgs, TextArgs,
};

/// The most text `clipboard get` returns, and how long it waits for the app that
/// owns the clipboard to send it.
const CLIPBOARD_LIMIT: usize = 64 * 1024 * 1024;
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(2);

/// The most clicks, key presses or scroll clicks in one command.
const MAX_REPEAT: u32 = 100;

/// A position given as X,Y and maybe a screenshot.
fn position([x, y]: [f64; 2], screenshot: Option<u64>) -> Position {
    match screenshot {
        Some(shot) => Position::Screenshot(ScreenshotId(shot), Point::from((x, y))),
        None => Position::Logical(Point::from((x, y))),
    }
}

fn at(at: At) -> Option<Position> {
    at.at.map(|point| position(point, at.screenshot))
}

fn button(button: Button) -> MouseButton {
    match button {
        Button::Left => MouseButton::Left,
        Button::Right => MouseButton::Right,
        Button::Middle => MouseButton::Middle,
    }
}

fn repeat(name: &str, count: u32) -> Result<u32, Failure> {
    if (1..=MAX_REPEAT).contains(&count) {
        Ok(count)
    } else {
        Err(format!("{name} must be from 1 to {MAX_REPEAT}").into())
    }
}

/// Performs input, waiting for the window to settle unless `no_wait`.
async fn perform(driver: &Driver, input: Input, no_wait: bool) -> Outcome {
    driver.perform(input, !no_wait).await??;
    Ok(Value::Null)
}

pub(super) async fn close(driver: &Driver, args: CloseArgs) -> Outcome {
    let id = WindowId(args.window);
    let (result, commits) = driver
        .run(move |state| {
            let state = state.tessera_mut();
            (state.close_window(id), state.commits(id))
        })
        .await?;
    result.map_err(|err| err.to_string())?;
    if !args.settle.no_wait {
        driver.settle(id, commits).await?;
    }
    let closed = driver
        .run(move |state| state.tessera().window(id).is_none())
        .await?;
    json(CloseResult { closed })
}

pub(super) async fn resize(driver: &Driver, args: ResizeArgs) -> Outcome {
    let id = WindowId(args.window);
    let [width, height] = args.size;
    if width < 1 || height < 1 {
        return Err("the size must be at least 1x1".into());
    }
    let (result, commits) = driver
        .run(move |state| {
            let state = state.tessera_mut();
            let max = crate::output::logical_rect(&state.output).size;
            let size: Size<i32, Logical> = (
                (width.min(i32::MAX as u32) as i32).min(max.w),
                (height.min(i32::MAX as u32) as i32).min(max.h),
            )
                .into();
            (
                state.resize_window(id, size).map(|()| size),
                state.commits(id),
            )
        })
        .await?;
    let size = result.map_err(|err| err.to_string())?;
    if !args.settle.no_wait {
        driver.settle(id, commits).await?;
    }
    json(ResizeResult {
        size: [size.w as u32, size.h as u32],
    })
}

pub(super) async fn focus(driver: &Driver, window: u64) -> Outcome {
    let id = WindowId(window);
    driver
        .run(move |state| state.focus_window(id))
        .await?
        .map_err(|err| err.to_string())?;
    Ok(Value::Null)
}

pub(super) async fn click(driver: &Driver, args: ClickArgs) -> Outcome {
    let input = Input::Click {
        window: WindowId(args.window),
        at: at(args.at),
        button: button(args.button),
        count: repeat("--count", args.count)?,
        modifiers: args.mods,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn pointer_move(driver: &Driver, args: MoveArgs) -> Outcome {
    let input = Input::Move {
        window: WindowId(args.window),
        to: position(args.at, args.screenshot),
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn drag(driver: &Driver, args: DragArgs) -> Outcome {
    let input = Input::Drag {
        window: WindowId(args.window),
        from: position(args.from, args.screenshot),
        to: position(args.to, args.screenshot),
        button: button(args.button),
        steps: repeat("--steps", args.steps)?,
        modifiers: args.mods,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn mouse_button(driver: &Driver, args: ButtonArgs, state: ButtonState) -> Outcome {
    let input = Input::Button {
        window: WindowId(args.window),
        at: at(args.at),
        button: button(args.button),
        state,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn scroll(driver: &Driver, args: ScrollArgs) -> Outcome {
    let clicks = repeat("the clicks", args.clicks)? as i32;
    let (axis, steps) = match args.direction {
        Direction::Up => (Axis::Vertical, -clicks),
        Direction::Down => (Axis::Vertical, clicks),
        Direction::Left => (Axis::Horizontal, -clicks),
        Direction::Right => (Axis::Horizontal, clicks),
    };
    let input = Input::Scroll {
        window: WindowId(args.window),
        at: at(args.at),
        axis,
        steps,
        modifiers: args.mods,
    };
    perform(driver, input, args.settle.no_wait).await
}

/// `type`, or `insert` if `insert` is set.
pub(super) async fn text(driver: &Driver, args: TextArgs, insert: bool) -> Outcome {
    let window = WindowId(args.window);
    // The CLI reads stdin when the text is omitted
    let text = args.text.ok_or("no text given")?;
    let input = match insert {
        true => Input::InsertText { window, text },
        false => Input::Type { window, text },
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn key(driver: &Driver, args: KeyArgs) -> Outcome {
    if args.keys.is_empty() {
        return Err("no keys given".into());
    }
    let input = Input::Key {
        window: WindowId(args.window),
        combos: args.keys,
        repeat: repeat("--repeat", args.repeat)?,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn hold_key(driver: &Driver, args: HoldKeyArgs) -> Outcome {
    let duration = seconds(args.seconds)?;
    if duration.is_zero() {
        return Err("the time must be more than 0 seconds".into());
    }
    let input = Input::HoldKey {
        window: WindowId(args.window),
        combo: args.keys,
        duration,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn pointer(driver: &Driver, args: PointerArgs) -> Outcome {
    let id = WindowId(args.window);
    let shot = args.screenshot.map(ScreenshotId);
    let result = driver
        .run(move |state| {
            let logical = state.pointer_logical(id)?;
            let (x, y) = match shot {
                Some(shot) => {
                    let position = state.to_screenshot(id, shot, logical)?;
                    (position.x, position.y)
                }
                None => (logical.x, logical.y),
            };
            let tessera = state.tessera();
            let in_window = (tessera.pointer_location()).is_some_and(|(window, _)| window == id);
            let cursor = match tessera.cursor() {
                _ if !in_window => None,
                CursorImageStatus::Named(icon) => Some(icon.name().to_owned()),
                CursorImageStatus::Hidden => Some("hidden".to_owned()),
                // An image the app drew, which has no name
                CursorImageStatus::Surface(_) => None,
            };
            Ok::<_, InputError>(PointerResult { x, y, cursor })
        })
        .await?;
    json(result.map_err(|err| err.to_string())?)
}

pub(super) async fn clipboard(driver: &Driver, request: ClipboardRequest) -> Outcome {
    match request {
        ClipboardRequest::Get(args) => {
            let selection = selection(args.primary);
            let fd = driver
                .run(move |state| state.tessera_mut().request_clipboard(selection))
                .await?
                .map_err(|err| err.to_string())?;
            // A client only writes once the request is flushed, after this job, so read
            // on another thread
            let text = tokio::task::spawn_blocking(move || {
                crate::read_clipboard(fd, CLIPBOARD_LIMIT, CLIPBOARD_TIMEOUT)
            })
            .await
            .map_err(|err| err.to_string())?
            .map_err(|err| format!("cannot read {selection}: {err}"))?;
            json(ClipboardResult {
                text: text.text,
                truncated: text.truncated,
                lossy: text.lossy,
            })
        }
        ClipboardRequest::Set(args) => {
            let selection = selection(args.primary);
            let text = args.text.ok_or("no text given")?;
            driver
                .run(move |state| state.tessera_mut().set_clipboard(selection, &text))
                .await?;
            Ok(Value::Null)
        }
    }
}

fn selection(primary: bool) -> Selection {
    match primary {
        true => Selection::Primary,
        false => Selection::Clipboard,
    }
}
