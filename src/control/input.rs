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

use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ContentHint, ContentPurpose,
};

use super::{Failure, Outcome, json, seconds};
use crate::{
    Commits, DecorationMode, GestureKind, InputDevice, MouseButton, ScrollSource, Selection,
    Tessera, WindowId,
    agent::{InputError, Position, ScreenshotId, TouchChange},
    driver::{Driver, GestureStyle, Input, ScrollStyle},
};

use super::protocol::{
    At, Button, ButtonArgs, ClickArgs, ClipboardRequest, ClipboardResult, CloseArgs, CloseResult,
    DecorationsArgs, DecorationsChoice, DecorationsResult, Device, DeviceRequest, Direction,
    DismissPopupsArgs, DismissPopupsResult, DragArgs, GestureArgs, KeyArgs, MoveArgs, PointerArgs,
    PointerGestureRequest, PointerResult, PreeditArgs, ResizeArgs, ResizeResult, ScrollArgs,
    ScrollSourceArg, SwipeArgs, TapArgs, TextArgs, TextInputArgs, TextInputResult, TouchArgs,
    TouchChangeArg,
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

/// Waits for a window to settle after a request, unless `no_wait`, and then reads
/// what the command prints about it. Fails if the window closed meanwhile, rather
/// than printing something about a window that is gone: its app has likely crashed.
/// `after` says what was done to it.
async fn settle_then<T: Send + 'static>(
    driver: &Driver,
    id: WindowId,
    commits: Option<Commits>,
    no_wait: bool,
    after: &str,
    read: impl FnOnce(&Tessera) -> T + Send + 'static,
) -> Result<T, Failure> {
    if !no_wait {
        driver.settle(id, commits).await?;
    }
    let read = driver
        .run(move |state| {
            let state = state.tessera();
            state.window(id).map(|_| read(state))
        })
        .await?;
    read.ok_or_else(|| format!("window {id} closed after {after}").into())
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

pub(super) async fn dismiss_popups(driver: &Driver, args: DismissPopupsArgs) -> Outcome {
    let id = WindowId(args.window);
    let (result, commits) = driver
        .run(move |state| {
            let state = state.tessera_mut();
            (state.dismiss_popups(id), state.commits(id))
        })
        .await?;
    let dismissed = result.map_err(|err| err.to_string())?;
    let after = "its popups were dismissed";
    let has_popups = settle_then(
        driver,
        id,
        commits,
        args.settle.no_wait,
        after,
        move |state| state.window_info(id).is_some_and(|info| info.has_popups),
    )
    .await?;
    json(DismissPopupsResult {
        dismissed,
        has_popups,
    })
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
    let after = "it was asked to resize";
    settle_then(driver, id, commits, args.settle.no_wait, after, |_| ()).await?;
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
    let source = match args.source {
        ScrollSourceArg::Wheel => ScrollSource::Wheel,
        ScrollSourceArg::Finger => ScrollSource::Finger,
        ScrollSourceArg::Continuous => ScrollSource::Continuous,
        ScrollSourceArg::WheelTilt => ScrollSource::WheelTilt,
    };
    let wheel = matches!(source, ScrollSource::Wheel | ScrollSource::WheelTilt);
    if wheel && args.pixels.is_some() {
        return Err("--pixels is for finger and continuous scrolling".into());
    }
    if wheel && args.no_stop {
        return Err("--no-stop is for finger and continuous scrolling".into());
    }
    if let Some(pixels) = args.pixels
        && !(pixels.is_finite() && pixels >= 0.0)
    {
        return Err("--pixels must be 0 or more".into());
    }
    let frames = match args.steps {
        Some(steps) => repeat("--steps", steps)?,
        None if wheel => 1,
        None => 10,
    };
    let input = Input::Scroll {
        window: WindowId(args.window),
        at: at(args.at),
        axis,
        steps,
        style: ScrollStyle {
            source,
            frames,
            pixels: args.pixels,
            stop: !args.no_stop,
            inverted: args.natural,
        },
        modifiers: args.mods,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn touch(driver: &Driver, args: TouchArgs) -> Outcome {
    let changes = (args.changes.iter())
        .map(|change| match *change {
            TouchChangeArg::Down { id, at } => TouchChange::Down {
                id,
                at: position(at, args.screenshot),
            },
            TouchChangeArg::Move { id, at } => TouchChange::Motion {
                id,
                at: position(at, args.screenshot),
            },
            TouchChangeArg::Up { id } => TouchChange::Up { id },
        })
        .collect();
    let input = Input::Touch {
        window: WindowId(args.window),
        changes,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn tap(driver: &Driver, args: TapArgs) -> Outcome {
    let input = Input::Tap {
        window: WindowId(args.window),
        at: position(args.at, args.screenshot),
        count: repeat("--count", args.count)?,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn swipe(driver: &Driver, args: SwipeArgs) -> Outcome {
    let input = Input::Swipe {
        window: WindowId(args.window),
        from: position(args.from, args.screenshot),
        to: position(args.to, args.screenshot),
        steps: repeat("--steps", args.steps)?,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn touch_cancel(driver: &Driver) -> Outcome {
    driver
        .run(|state| state.tessera_mut().touch_cancel())
        .await?
        .map_err(|err| InputError::from(err).to_string())?;
    Ok(Value::Null)
}

/// The most fingers a gesture takes.
const MAX_FINGERS: u32 = 10;

pub(super) async fn gesture(driver: &Driver, request: PointerGestureRequest) -> Outcome {
    let point = |by: Option<[f64; 2]>| {
        let [x, y] = by.unwrap_or_default();
        Point::<f64, Logical>::from((x, y))
    };
    let (args, style) = match request {
        PointerGestureRequest::Swipe(args) => {
            let style = GestureStyle {
                delta: point(args.by),
                steps: repeat("--steps", args.steps)?,
                ..GestureStyle::new(GestureKind::Swipe)
            };
            (args.gesture, style)
        }
        PointerGestureRequest::Pinch(args) => {
            if !(args.scale.is_finite() && args.scale > 0.0) {
                return Err("--scale must be more than 0".into());
            }
            if !args.rotate.is_finite() {
                return Err("--rotate must be a number of degrees".into());
            }
            let style = GestureStyle {
                delta: point(args.by),
                scale: args.scale,
                rotation: args.rotate,
                steps: repeat("--steps", args.steps)?,
                ..GestureStyle::new(GestureKind::Pinch)
            };
            (args.gesture, style)
        }
        PointerGestureRequest::Hold(args) => {
            let style = GestureStyle {
                wait: seconds(args.seconds)?,
                ..GestureStyle::new(GestureKind::Hold)
            };
            (args.gesture, style)
        }
    };
    let GestureArgs {
        window,
        at: position,
        fingers,
        no_end,
        cancel,
        settle,
    } = args;
    if let Some(fingers) = fingers
        && !(1..=MAX_FINGERS).contains(&fingers)
    {
        return Err(format!("--fingers must be from 1 to {MAX_FINGERS}").into());
    }
    let input = Input::Gesture {
        window: WindowId(window),
        at: at(position),
        style: GestureStyle {
            fingers,
            end: (!no_end).then_some(cancel),
            ..style
        },
    };
    perform(driver, input, settle.no_wait).await
}

pub(super) async fn device(driver: &Driver, request: DeviceRequest) -> Outcome {
    let device = |device| match device {
        Device::Pointer => InputDevice::Pointer,
        Device::Keyboard => InputDevice::Keyboard,
        Device::Touch => InputDevice::Touch,
    };
    match request {
        DeviceRequest::List => {
            let devices = driver
                .run(|state| {
                    let state = state.tessera();
                    [
                        InputDevice::Pointer,
                        InputDevice::Keyboard,
                        InputDevice::Touch,
                    ]
                    .into_iter()
                    .filter(|&device| state.has_device(device))
                    .map(InputDevice::name)
                    .collect::<Vec<_>>()
                })
                .await?;
            json(devices)
        }
        DeviceRequest::Add(args) => {
            let device = device(args.device);
            driver
                .run(move |state| state.tessera_mut().add_device(device))
                .await?;
            Ok(Value::Null)
        }
        DeviceRequest::Remove(args) => {
            let device = device(args.device);
            driver
                .run(move |state| state.tessera_mut().remove_device(device))
                .await?;
            Ok(Value::Null)
        }
    }
}

/// `type`, or `ime insert` if `insert` is set.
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

pub(super) async fn preedit(driver: &Driver, args: PreeditArgs) -> Outcome {
    let chars = args.text.chars().count();
    let cursor = match (args.no_cursor, args.cursor) {
        (true, _) => None,
        (false, None) => Some([chars, chars]),
        (false, Some(cursor)) => Some(cursor),
    };
    let cursor = match cursor {
        Some([start, end]) if start > end || end > chars => {
            return Err(format!("the cursor must be within the text's {chars} characters").into());
        }
        // The protocol counts bytes
        Some([start, end]) => {
            let byte = |pos: usize| {
                (args.text.char_indices())
                    .nth(pos)
                    .map_or(args.text.len(), |(byte, _)| byte)
            };
            Some(byte(start)..byte(end))
        }
        None => None,
    };
    let input = Input::Preedit {
        window: WindowId(args.window),
        text: args.text,
        cursor,
    };
    perform(driver, input, args.settle.no_wait).await
}

pub(super) async fn text_input(driver: &Driver, args: TextInputArgs) -> Outcome {
    let window = args.window.map(WindowId);
    if let Some(id) = window {
        driver.focus_text_input(id).await??;
    }
    let field = driver
        .run(move |state| {
            let state = state.tessera();
            // It may have closed while its text field was waited for
            match window {
                Some(id) if state.window(id).is_none() => {
                    Err(format!("window {id} closed after it was focused"))
                }
                _ => Ok(state.text_input()),
            }
        })
        .await??
        .map(|field| TextInputResult {
            window: field.window.map(|id| id.0),
            purpose: purpose_name(field.purpose).to_owned(),
            hints: hint_names(field.hint),
        });
    json(field)
}

fn purpose_name(purpose: ContentPurpose) -> &'static str {
    match purpose {
        ContentPurpose::Normal => "normal",
        ContentPurpose::Alpha => "alpha",
        ContentPurpose::Digits => "digits",
        ContentPurpose::Number => "number",
        ContentPurpose::Phone => "phone",
        ContentPurpose::Url => "url",
        ContentPurpose::Email => "email",
        ContentPurpose::Name => "name",
        ContentPurpose::Password => "password",
        ContentPurpose::Pin => "pin",
        ContentPurpose::Date => "date",
        ContentPurpose::Time => "time",
        ContentPurpose::Datetime => "datetime",
        ContentPurpose::Terminal => "terminal",
        _ => "unknown",
    }
}

fn hint_names(hint: ContentHint) -> Vec<String> {
    const NAMES: &[(ContentHint, &str)] = &[
        (ContentHint::Completion, "completion"),
        (ContentHint::Spellcheck, "spellcheck"),
        (ContentHint::AutoCapitalization, "auto-capitalization"),
        (ContentHint::Lowercase, "lowercase"),
        (ContentHint::Uppercase, "uppercase"),
        (ContentHint::Titlecase, "titlecase"),
        (ContentHint::HiddenText, "hidden-text"),
        (ContentHint::SensitiveData, "sensitive-data"),
        (ContentHint::Latin, "latin"),
        (ContentHint::Multiline, "multiline"),
    ];
    (NAMES.iter())
        .filter(|(flag, _)| hint.contains(*flag))
        .map(|(_, name)| (*name).to_owned())
        .collect()
}

pub(super) async fn decorations(driver: &Driver, args: DecorationsArgs) -> Outcome {
    let id = WindowId(args.window);
    let Some(mode) = args.mode else {
        let mode = driver
            .run(move |state| {
                let state = state.tessera();
                state.window(id).map(|_| state.decoration_mode(id))
            })
            .await?
            .ok_or_else(|| format!("no window with ID {id}"))?;
        return decorations_result(mode);
    };
    let mode = match mode {
        DecorationsChoice::Client => Some(DecorationMode::ClientSide),
        DecorationsChoice::Server => Some(DecorationMode::ServerSide),
        DecorationsChoice::App => None,
    };
    let (result, commits) = driver
        .run(move |state| {
            let state = state.tessera_mut();
            if !state.server_side_decorations() {
                let message = "the compositor doesn't offer server-side decorations; start it \
                               with --server-side-decorations";
                return (Err(message.to_owned()), None);
            }
            let result = state.set_decoration_mode(id, mode);
            (result.map_err(|err| err.to_string()), state.commits(id))
        })
        .await?;
    result?;
    let after = "its decorations were set";
    let mode = settle_then(
        driver,
        id,
        commits,
        args.settle.no_wait,
        after,
        move |state| state.decoration_mode(id),
    )
    .await?;
    decorations_result(mode)
}

fn decorations_result(mode: Option<DecorationMode>) -> Outcome {
    json(DecorationsResult {
        mode: mode.map(|mode| {
            match mode {
                DecorationMode::ClientSide => "client",
                DecorationMode::ServerSide => "server",
            }
            .to_owned()
        }),
    })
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

/// `key --hold`.
pub(super) async fn hold_key(driver: &Driver, args: KeyArgs) -> Outcome {
    let [combo] =
        <[String; 1]>::try_from(args.keys).map_err(|_| "--hold takes one key or combination")?;
    let duration = seconds(args.hold.unwrap_or_default())?;
    if duration.is_zero() {
        return Err("--hold must be more than 0 seconds".into());
    }
    let input = Input::HoldKey {
        window: WindowId(args.window),
        combo,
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
