/// Light diffuse tail from parallel, cross-fed stereo delay lines at 48 kHz.
#[derive(Debug)]
pub(super) struct Hall([Delay; 4]);

impl Hall {
    pub(super) fn new() -> Self {
        Self([
            Delay::new(1423),
            Delay::new(1789),
            Delay::new(2081),
            Delay::new(2593),
        ])
    }

    pub(super) fn process(&mut self, [left, right]: [f64; 2]) -> [f64; 2] {
        let (mut wet_left, mut wet_right) = (0.0, 0.0);
        for delay in &mut self.0 {
            let [l, r] = delay.exchange([left, right]);
            wet_left += l;
            wet_right += r;
        }
        [left + wet_left * 0.04, right + wet_right * 0.04]
    }

    pub(super) fn clear(&mut self) {
        for delay in &mut self.0 {
            delay.frames.fill([0.0; 2]);
        }
    }
}

#[derive(Debug)]
struct Delay {
    frames: Vec<[f64; 2]>,
    cursor: usize,
}

impl Delay {
    fn new(length: usize) -> Self {
        Self {
            frames: vec![[0.0; 2]; length],
            cursor: 0,
        }
    }

    fn exchange(&mut self, [left, right]: [f64; 2]) -> [f64; 2] {
        let Some(frame) = self.frames.get_mut(self.cursor) else {
            return [0.0; 2];
        };
        let [l, r] = *frame;
        *frame = [
            left + 0.55 * (0.8 * l + 0.2 * r),
            right + 0.55 * (0.8 * r + 0.2 * l),
        ];
        self.cursor = (self.cursor + 1) % self.frames.len();
        [l, r]
    }
}
