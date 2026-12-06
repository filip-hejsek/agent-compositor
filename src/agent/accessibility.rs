//! Accessibility trees as compact text, with bounds in screenshot pixels.

use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};

use super::Agent;
use crate::{
    WindowId,
    accessibility::{Element, state},
};

/// Roles of containers that are left out when they have no name and can't be
/// focused; their children take their place.
const CONTAINERS: &[&str] = &[
    "filler",
    "grouping",
    "invalid",
    "layered pane",
    "panel",
    "redundant object",
    "scroll pane",
    "section",
    "separator",
    "tool bar",
    "unknown",
    "viewport",
];

/// Roles whose elements are left out when they have the same name as their parent,
/// such as the label inside a button.
const TEXT_ROLES: &[&str] = &["label", "static"];

/// What [`Agent::accessibility_target`] found out about a window.
pub struct AccessibilityTarget {
    pub pid: Option<u32>,
    pub title: Option<String>,
    /// Where the window geometry is in the window's surface.
    geometry: Rectangle<i32, Logical>,
    /// Screenshot pixels per logical pixel.
    scale: Scale<f64>,
    /// The size of the screenshot that coordinates refer to.
    image_size: Size<i32, Physical>,
}

impl Agent {
    /// What's needed to read a window's accessibility tree and show it in screenshot
    /// pixels, or `None` if there is no such window or it has no content yet.
    ///
    /// Bounds refer to the window's last screenshot if it is still valid, and
    /// otherwise to the screenshot it would get now, which input tools then accept
    /// as if it had been taken.
    pub fn accessibility_target(&mut self, id: WindowId) -> Option<AccessibilityTarget> {
        let info = self.tessera.window_info(id)?;
        let geometry = self.tessera.window(id)?.geometry();
        let frame = match self.screenshot_frame(id) {
            Ok(frame) => frame,
            Err(_) => {
                let full_size = self.tessera.screenshot_size(id)?;
                let size = self.image_limits.fit(full_size);
                let logical = full_size.to_f64().to_logical(self.output_scale());
                self.record_screenshot(id, size, logical);
                self.screenshot_frame(id).ok()?
            }
        };
        Some(AccessibilityTarget {
            pid: info.pid,
            title: info.title,
            geometry,
            scale: frame.scale,
            image_size: frame.image_size,
        })
    }
}

impl AccessibilityTarget {
    /// The tree as text: one element per line, indented by depth, with its role,
    /// name, bounds in screenshot pixels, text value and states, such as
    /// `push button "OK" [10, 20, 80, 30] focused`.
    ///
    /// Leaves out unnamed containers (lifting their children), text that repeats its
    /// parent's name, unnamed leaves that can't be focused, and elements without
    /// bounds or outside the screenshot.
    pub fn format(&self, root: &Element) -> String {
        // Toolkits differ in what window coordinates are relative to: the surface
        // (GTK 3, Chromium) or the window geometry (GTK 4). The frame's size tells.
        let origin = match root.extents {
            Some(extents) if extents.size == self.geometry.size => Point::default(),
            _ => self.geometry.loc,
        };
        let mut lines = Vec::new();
        self.format_element(root, None, origin, 0, &mut lines);
        lines.join("\n")
    }

    fn format_element(
        &self,
        element: &Element,
        parent_name: Option<&str>,
        origin: Point<i32, Logical>,
        depth: usize,
        lines: &mut Vec<String>,
    ) {
        let bounds = element
            .extents
            .and_then(|extents| self.to_pixels(extents, origin));
        let focusable = element.has(state::FOCUSABLE);
        let named = !element.name.is_empty() || element.value.is_some();
        let skip = bounds.is_none()
            || (!named && !focusable && CONTAINERS.contains(&element.role.as_str()))
            || (TEXT_ROLES.contains(&element.role.as_str())
                && !element.name.is_empty()
                && parent_name == Some(element.name.as_str()))
            || (!named && !focusable && element.children.is_empty());
        // The root is always shown, so there is one tree
        let depth = if skip && depth > 0 {
            depth
        } else {
            lines.push(self.line(element, bounds, depth));
            depth + 1
        };
        for child in &element.children {
            self.format_element(child, Some(&element.name), origin, depth, lines);
        }
    }

    fn line(
        &self,
        element: &Element,
        bounds: Option<Rectangle<i32, Physical>>,
        depth: usize,
    ) -> String {
        let mut line = "  ".repeat(depth);
        line += &element.role;
        if !element.name.is_empty() {
            line += " ";
            line += &quote(&element.name);
        }
        if let Some(bounds) = bounds {
            line += &format!(
                " [{}, {}, {}, {}]",
                bounds.loc.x, bounds.loc.y, bounds.size.w, bounds.size.h
            );
        }
        if let Some(value) = &element.value {
            line += " value=";
            line += &quote(value);
        }
        let states = [
            (element.has(state::FOCUSED), "focused"),
            (element.has(state::CHECKED), "checked"),
            (element.has(state::SELECTED), "selected"),
            (element.has(state::EXPANDED), "expanded"),
            (
                element.has(state::EXPANDABLE) && !element.has(state::EXPANDED),
                "collapsed",
            ),
            (
                element.has(state::FOCUSABLE)
                    && !element.has(state::ENABLED)
                    && !element.has(state::SENSITIVE),
                "disabled",
            ),
        ];
        for (_, name) in states.iter().filter(|(on, _)| *on) {
            line += " ";
            line += name;
        }
        line
    }

    /// Bounds relative to `origin` in screenshot pixels, clipped to the screenshot, or
    /// `None` if they are empty or outside it.
    fn to_pixels(
        &self,
        extents: Rectangle<i32, Logical>,
        origin: Point<i32, Logical>,
    ) -> Option<Rectangle<i32, Physical>> {
        if extents.size.w <= 0 || extents.size.h <= 0 {
            return None;
        }
        let loc = extents.loc - origin;
        let x0 = (loc.x as f64 * self.scale.x).round() as i32;
        let y0 = (loc.y as f64 * self.scale.y).round() as i32;
        let x1 = ((loc.x + extents.size.w) as f64 * self.scale.x).round() as i32;
        let y1 = ((loc.y + extents.size.h) as f64 * self.scale.y).round() as i32;
        let image = Rectangle::from_size(self.image_size);
        Rectangle::from_extremities((x0, y0), (x1, y1))
            .intersection(image)
            .filter(|bounds| !bounds.is_empty())
    }
}

/// A string in double quotes, with JSON escapes, cut to 100 characters.
fn quote(text: &str) -> String {
    let mut cut: String = text.chars().take(100).collect();
    if cut.len() < text.len() {
        cut += "…";
    }
    serde_json::to_string(&cut).expect("strings serialize")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(role: &str, name: &str, extents: [i32; 4], children: Vec<Element>) -> Element {
        let [x, y, w, h] = extents;
        Element {
            role: role.into(),
            name: name.into(),
            states: state::SHOWING | state::ENABLED,
            extents: Some(Rectangle::new((x, y).into(), (w, h).into())),
            value: None,
            children,
        }
    }

    fn target(geometry: Rectangle<i32, Logical>, scale: f64) -> AccessibilityTarget {
        AccessibilityTarget {
            pid: None,
            title: None,
            geometry,
            scale: Scale { x: scale, y: scale },
            image_size: geometry.size.to_f64().to_physical(scale).to_i32_round(),
        }
    }

    #[test]
    fn compact_tree() {
        let mut entry = element("entry", "", [10, 30, 100, 20], vec![]);
        entry.value = Some("hi \"there\"".into());
        entry.states |= state::FOCUSABLE | state::FOCUSED;
        let tree = element(
            "frame",
            "Title",
            [0, 0, 400, 300],
            vec![element(
                "panel",
                "",
                [0, 0, 400, 300],
                vec![
                    element(
                        "push button",
                        "OK",
                        [10, 60, 80, 30],
                        vec![element("label", "OK", [12, 62, 76, 26], vec![])],
                    ),
                    entry,
                    element("image", "", [0, 0, 10, 10], vec![]),
                    element("label", "Far away", [0, 900, 10, 10], vec![]),
                ],
            )],
        );
        // Relative to the window geometry, whose size the frame has
        let at_geometry = target(Rectangle::new((20, 10).into(), (400, 300).into()), 1.0);
        assert_eq!(
            at_geometry.format(&tree),
            "frame \"Title\" [0, 0, 400, 300]\n  \
             push button \"OK\" [10, 60, 80, 30]\n  \
             entry [10, 30, 100, 20] value=\"hi \\\"there\\\"\" focused"
        );
        // Relative to the surface, with shadows around the geometry, at scale 2: the
        // button sticks out of the geometry on the left, so it is cut
        let mut tree = tree;
        tree.extents = Some(Rectangle::new((0, 0).into(), (440, 320).into()));
        let in_surface = target(Rectangle::new((20, 10).into(), (400, 300).into()), 2.0);
        assert_eq!(
            in_surface.format(&tree).lines().nth(1),
            Some("  push button \"OK\" [0, 100, 140, 60]")
        );
    }
}
