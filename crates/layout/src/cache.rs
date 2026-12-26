//! Per-box layout cache: one full layout plus a few measurements, keyed on the exact input.

use taffy::{LayoutInput, LayoutOutput, RunMode};

#[derive(Default)]
pub(crate) struct Cache {
    full: Option<Box<(LayoutInput, LayoutOutput)>>,
    measured: Vec<(LayoutInput, LayoutOutput)>,
    next: u8,
    min_max: [Option<MinMax>; 2],
}

/// Min-content and max-content border-box widths, ignoring the box's own `width`, and the height
/// of the content that they are for.
type MinMax = ((f32, f32), Option<f32>);

const SLOTS: usize = 6;

fn matches(key: &LayoutInput, out: &LayoutOutput, i: &LayoutInput) -> bool {
    if key.sizing_mode != i.sizing_mode || key.vertical_margins_are_collapsible != i.vertical_margins_are_collapsible {
        return false;
    }
    if key.parent_size != i.parent_size {
        return false;
    }
    if key.axis != i.axis && key.axis != taffy::RequestedAxis::Both {
        return false;
    }
    let known = |k: Option<f32>, i: Option<f32>, size: f32| k == i || i.is_some() && k.is_none() && i == Some(size);
    // A known size that the box would have picked anyway gives the same measurement.
    if i.run_mode == RunMode::PerformLayout {
        if key.known_dimensions != i.known_dimensions || key.known_dimensions_are_definite != i.known_dimensions_are_definite {
            return false;
        }
    } else if !known(key.known_dimensions.width, i.known_dimensions.width, out.size.width)
        || key.known_dimensions.height != i.known_dimensions.height
        || key.known_dimensions_are_definite != i.known_dimensions_are_definite
    {
        return false;
    }
    (i.known_dimensions.width.is_some() || key.available_space.width == i.available_space.width)
        && (i.known_dimensions.height.is_some() || key.available_space.height == i.available_space.height)
}

impl Cache {
    pub fn get(&self, i: &LayoutInput) -> Option<LayoutOutput> {
        if let Some(f) = &self.full
            && matches(&f.0, &f.1, i)
        {
            return Some(f.1.clone());
        }
        if i.run_mode == RunMode::PerformLayout {
            return None;
        }
        self.measured.iter().find(|m| matches(&m.0, &m.1, i)).map(|m| m.1.clone())
    }

    pub fn store(&mut self, i: &LayoutInput, o: &LayoutOutput) {
        if i.run_mode == RunMode::PerformLayout {
            self.full = Some(Box::new((*i, o.clone())));
        } else if self.measured.len() < SLOTS {
            self.measured.push((*i, o.clone()));
        } else {
            self.measured[self.next as usize % SLOTS] = (*i, o.clone());
            self.next = self.next.wrapping_add(1);
        }
    }

    pub fn min_max(&self, h: Option<f32>) -> Option<(f32, f32)> {
        self.min_max.iter().flatten().find(|m| m.1 == h).map(|m| m.0)
    }
    pub fn store_min_max(&mut self, h: Option<f32>, v: (f32, f32)) {
        self.min_max = [Some((v, h)), self.min_max[0]];
    }

    /// Forget the full layout: descendants were moved by something else.
    pub fn drop_full(&mut self) {
        self.full = None;
    }
}
