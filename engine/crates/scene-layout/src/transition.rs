use super::{ComputedStyle, LengthVal, NodeId, Rgba};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub(crate) struct Transition {
    property: String,
    duration: f64,
    delay: f64,
    easing: [f64; 4],
}

impl Transition {
    pub fn parse(shorthand: &str) -> Option<Self> {
        let mut property = "all";
        let mut duration = None;
        let mut delay = 0.0;
        let mut easing = [0.25, 0.1, 0.25, 1.0];
        for word in shorthand.split_whitespace() {
            match word {
                "linear" => easing = [0.0, 0.0, 1.0, 1.0],
                "ease" => {}
                "ease-in" => easing = [0.42, 0.0, 1.0, 1.0],
                "ease-out" => easing = [0.0, 0.0, 0.58, 1.0],
                "ease-in-out" => easing = [0.42, 0.0, 0.58, 1.0],
                "none" => return None,
                _ => {
                    let Some((num, scale)) = word
                        .strip_suffix("ms")
                        .map(|v| (v, 1.0))
                        .or_else(|| word.strip_suffix('s').map(|v| (v, 1000.0)))
                    else {
                        property = word;
                        continue;
                    };
                    let Ok(num) = num.parse::<f64>() else {
                        property = word;
                        continue;
                    };
                    let time = num * scale;
                    if !time.is_finite() {
                        return None;
                    }
                    if duration.is_none() {
                        duration = Some(time);
                    } else {
                        delay = time;
                    }
                }
            }
        }
        Some(Self {
            property: property.into(),
            duration: duration.filter(|v| *v > 0.0)?,
            delay,
            easing,
        })
    }

    fn progress(&self, elapsed: f64) -> f32 {
        let x = ((elapsed - self.delay) / self.duration).clamp(0.0, 1.0);
        let [x1, y1, x2, y2] = self.easing;
        if x == 0.0 || x == 1.0 || (x1 == y1 && x2 == y2) {
            return x as f32;
        }
        let cubic = |t: f64, a, b| 3.0 * t * (1.0 - t) * ((1.0 - t) * a + t * b) + t * t * t;
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if cubic(mid, x1, x2) < x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        cubic((lo + hi) / 2.0, y1, y2) as f32
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    Length(LengthVal),
    Number(f32),
    Color(Rgba),
}

#[derive(Debug, Clone)]
struct Track {
    from: Value,
    to: Value,
    start: f64,
    spec: Transition,
}

impl Track {
    fn sample(&self, now: f64) -> Value {
        use LengthVal::*;
        use Value::*;
        if self.from == self.to {
            return self.to;
        }
        let t = self.spec.progress(now - self.start);
        if t >= 1.0 {
            return self.to;
        }
        let mix = |a: f32, b: f32| a + (b - a) * t;
        match (self.from, self.to) {
            (Length(Px(a)), Length(Px(b))) => Length(Px(mix(a, b))),
            (Length(Percent(a)), Length(Percent(b))) => Length(Percent(mix(a, b))),
            (Length(Vw(a)), Length(Vw(b))) => Length(Vw(mix(a, b))),
            (Length(Vh(a)), Length(Vh(b))) => Length(Vh(mix(a, b))),
            (Number(a), Number(b)) => Number(mix(a, b)),
            (Color(a), Color(b)) => {
                let alpha = mix(a.a as f32, b.a as f32);
                let channel = |x: u8, y: u8| {
                    if alpha == 0.0 {
                        return 0;
                    }
                    (mix(x as f32 * a.a as f32, y as f32 * b.a as f32) / alpha).round() as u8
                };
                Color(Rgba {
                    r: channel(a.r, b.r),
                    g: channel(a.g, b.g),
                    b: channel(a.b, b.b),
                    a: alpha.round() as u8,
                })
            }
            _ => self.to,
        }
    }
}

/// Owned by the tab. A fork copies transition endpoints and their virtual start times.
#[derive(Debug, Clone, Default)]
pub struct TransitionState(BTreeMap<(NodeId, &'static str), Track>);

impl TransitionState {
    /// Pass the previous frame time so a tick past the endpoint paints the final state.
    pub fn is_animating(&self, now: f64) -> bool {
        self.0
            .values()
            .any(|t| t.from != t.to && now < t.start + t.spec.delay + t.spec.duration)
    }

    pub(crate) fn sample(&mut self, styles: &mut BTreeMap<NodeId, ComputedStyle>, now: f64) {
        use Value::*;
        let mut old = std::mem::take(&mut self.0);
        for (&id, style) in styles {
            if style.transitions.is_empty() {
                continue;
            }
            let mut sample = |name: &'static str, to: Value| {
                let Some(spec) = style.transitions.iter().rev().find(|s| {
                    s.property == "all"
                        || s.property == name
                        || (s.property == "background" && name == "background-color")
                }) else {
                    return to;
                };
                let key = (id, name);
                let track = match old.remove(&key) {
                    Some(prev) if prev.to == to => prev,
                    prev => Track {
                        from: prev.map(|p| p.sample(now)).unwrap_or(to),
                        to,
                        start: now,
                        spec: spec.clone(),
                    },
                };
                let value = track.sample(now);
                self.0.insert(key, track);
                value
            };
            for (name, slot) in [
                ("width", &mut style.width),
                ("height", &mut style.height),
                ("left", &mut style.left),
                ("right", &mut style.right),
                ("top", &mut style.top),
                ("bottom", &mut style.bottom),
            ] {
                if let Length(v) = sample(name, Length(*slot)) {
                    *slot = v;
                }
            }
            for (name, slot) in [
                ("opacity", &mut style.opacity),
                ("border-radius", &mut style.border_radius),
            ] {
                if let Number(v) = sample(name, Number(*slot)) {
                    *slot = v;
                }
            }
            for (name, slot) in [
                ("color", &mut style.color),
                ("background-color", &mut style.background_color),
                ("border-color", &mut style.border_color),
            ] {
                if let Color(v) = sample(name, Color(*slot)) {
                    *slot = v;
                }
            }
        }
    }
}
