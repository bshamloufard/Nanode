//! The agent's input, as `xdotool` arguments.

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// One input from the agent, in display pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// Move the pointer.
    Move { x: i32, y: i32 },
    /// Press and release `button` at a point, `count` times.
    Click {
        x: i32,
        y: i32,
        button: Button,
        count: u8,
    },
    /// Press `button` at `from`, move to `to`, release.
    Drag {
        from: (i32, i32),
        to: (i32, i32),
        button: Button,
    },
    /// Type text as key presses.
    Type { text: String },
    /// Press a key or a chord, in X keysym names joined by `+`
    /// (`Return`, `ctrl+a`, `shift+Tab`).
    Key { keys: String },
    /// Scroll at a point: positive `dy` is down, positive `dx` is right, in
    /// wheel steps.
    Scroll { x: i32, y: i32, dx: i32, dy: i32 },
}

fn button_number(button: Button) -> &'static str {
    match button {
        Button::Left => "1",
        Button::Middle => "2",
        Button::Right => "3",
    }
}

/// The `xdotool` arguments for one input.
pub(super) fn xdotool_args(input: &Input) -> Vec<String> {
    let s = |v: &str| v.to_owned();
    match input {
        Input::Move { x, y } => vec![s("mousemove"), x.to_string(), y.to_string()],
        Input::Click { x, y, button, count } => vec![
            s("mousemove"),
            x.to_string(),
            y.to_string(),
            s("click"),
            s("--repeat"),
            (*count).max(1).to_string(),
            s(button_number(*button)),
        ],
        Input::Drag { from, to, button } => vec![
            s("mousemove"),
            from.0.to_string(),
            from.1.to_string(),
            s("mousedown"),
            s(button_number(*button)),
            s("mousemove"),
            to.0.to_string(),
            to.1.to_string(),
            s("mouseup"),
            s(button_number(*button)),
        ],
        // `--` so that text starting with a dash is not read as an option.
        Input::Type { text } => vec![s("type"), s("--delay"), s("12"), s("--"), text.clone()],
        Input::Key { keys } => vec![s("key"), s("--"), keys.clone()],
        Input::Scroll { x, y, dx, dy } => {
            let mut args = vec![s("mousemove"), x.to_string(), y.to_string()];
            // Wheel buttons: 4 up, 5 down, 6 left, 7 right.
            for (steps, back, forward) in [(*dy, "4", "5"), (*dx, "6", "7")] {
                if steps != 0 {
                    args.extend([
                        s("click"),
                        s("--repeat"),
                        steps.unsigned_abs().to_string(),
                        s(if steps < 0 { back } else { forward }),
                    ]);
                }
            }
            args
        }
    }
}
