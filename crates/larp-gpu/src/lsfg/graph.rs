//! LSFG's passes: what each reads and writes, at which size, in which order, and in which textures. Nothing of the
//! card is in here; [`super`] records it.
//!
//! The model works on the picture's luma at the flow's size and six halvings of it (its levels, 0 the finest):
//!
//! - once a frame, each level's features are made ([`Shader::Features`]) and kept for three frames, and what changed
//!   over those three is found at the finest level ([`Shader::Change`]);
//! - for each generated picture, from the coarsest level to the finest, the motion between the last two frames'
//!   features ([`Shader::Motion`]), and at the three finest a second motion and the blending
//!   ([`Shader::Second`], [`Shader::Blend`]); then the picture from the two frames ([`Shader::Picture`]).
//!
//! Passes that read nothing of each other run side by side, as one [`Stage`]; textures of one size and format whose
//! times of use do not meet are one texture ([`Graph::slots`]).

use super::dll::Shader;

/// The levels of the luma.
pub(super) const LEVELS: usize = 7;
/// The levels, from the finest, that have a second motion and a blending.
const FINE: usize = 3;
/// The frames whose features are kept.
pub(super) const KEPT: usize = 3;

/// What a texture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pixel {
    /// One 8-bit value.
    Luma,
    /// Four 8-bit values.
    Features,
    /// Four 16-bit floats.
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Texture {
    pub size: [u32; 2],
    pub pixel: Pixel,
}

/// What a pass reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Read {
    /// One of the textures between the passes, by its place in [`Graph::slot_of`].
    Texture(usize),
    /// A part of a level's features of `age` frames ago (0: this frame's).
    Features { level: usize, part: usize, age: usize },
    /// The picture of `age` frames ago.
    Picture { age: usize },
    /// Nothing: there is no coarser level.
    Nothing,
}

/// What a pass writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Write {
    Texture(usize),
    /// A part of this frame's features of a level.
    Features { level: usize, part: usize },
    /// The generated picture.
    Generated,
}

#[derive(Clone, Debug)]
pub(super) struct Pass {
    pub shader: Shader,
    pub reads: Vec<Read>,
    pub writes: Vec<Write>,
    /// The thread groups, across and down.
    pub groups: [u32; 2],
    /// The first of its chain: there is no coarser level's result to go on from.
    pub first: bool,
}

/// The passes, by their place in [`Graph::passes`], that run side by side.
pub(super) type Stage = Vec<usize>;

pub(super) struct Graph {
    pub passes: Vec<Pass>,
    /// Run once a frame, in order.
    pub shared: Vec<Stage>,
    /// Run for each generated picture, behind [`Self::shared`].
    pub generated: Vec<Stage>,
    /// The textures the passes name, but for the features.
    #[cfg(test)]
    pub textures: Vec<Texture>,
    /// The textures there are, and which of them each that the passes name is.
    pub slots: Vec<Texture>,
    pub slot_of: Vec<usize>,
    /// The size of each level's features, and how many textures hold one level's of one frame.
    pub features: [[u32; 2]; LEVELS],
    pub parts: usize,
}

fn at_least_one(size: [u32; 2]) -> [u32; 2] {
    size.map(|s| s.max(1))
}

fn half_up(size: [u32; 2]) -> [u32; 2] {
    size.map(|s| s.div_ceil(2))
}

/// The size the flow is found at.
fn flow_size(picture: [u32; 2], percent: u32) -> [u32; 2] {
    at_least_one(picture.map(|s| (u64::from(s) * u64::from(percent) / 100) as u32))
}

struct Builder {
    passes: Vec<Pass>,
    textures: Vec<Texture>,
}

impl Builder {
    fn textures(&mut self, count: usize, size: [u32; 2], pixel: Pixel) -> Vec<usize> {
        let first = self.textures.len();
        self.textures.extend(std::iter::repeat_n(Texture { size, pixel }, count));
        (first..first + count).collect()
    }

    /// A pass that covers `size` pixels, `side` to a thread group.
    fn pass(&mut self, shader: Shader, reads: Vec<Read>, writes: Vec<Write>, size: [u32; 2], side: u32, first: bool) {
        self.passes.push(Pass { shader, reads, writes, groups: size.map(|s| s.div_ceil(side)), first });
    }
}

fn read(textures: &[usize]) -> Vec<Read> {
    textures.iter().copied().map(Read::Texture).collect()
}

fn write(textures: &[usize]) -> Vec<Write> {
    textures.iter().copied().map(Write::Texture).collect()
}

/// The stage of each of `passes` (those before `from` are over): the first behind all that writes what it reads.
fn stages(passes: &[Pass], from: usize) -> Vec<Stage> {
    let mut stages: Vec<Stage> = Vec::new();
    let mut stage_of = vec![0; passes.len()];
    for (i, pass) in passes.iter().enumerate().skip(from) {
        let behind = |earlier: &Pass| {
            pass.reads.iter().any(|read| {
                earlier.writes.iter().any(|write| match (*read, *write) {
                    (Read::Texture(a), Write::Texture(b)) => a == b,
                    (Read::Features { level, part, age: 0 }, Write::Features { level: l, part: p }) => (level, part) == (l, p),
                    _ => false,
                })
            })
        };
        let stage = (from..i).filter(|&j| behind(&passes[j])).map(|j| stage_of[j] + 1).max().unwrap_or(0);
        stage_of[i] = stage;
        if stages.len() <= stage {
            stages.resize(stage + 1, Vec::new());
        }
        stages[stage].push(i);
    }
    stages
}

/// For textures written at the first and read last at the second of `lives` (stages): as few textures as their sizes
/// and times let hold them, and which holds each.
fn share(textures: &[Texture], lives: &[(usize, usize)]) -> (Vec<Texture>, Vec<usize>) {
    let mut order: Vec<usize> = (0..textures.len()).collect();
    order.sort_by_key(|&t| (lives[t].0, t));
    let (mut slots, mut busy_until, mut slot_of) = (Vec::new(), Vec::<usize>::new(), vec![0; textures.len()]);
    for t in order {
        let free = (0..slots.len()).find(|&s| slots[s] == textures[t] && busy_until[s] < lives[t].0);
        let slot = free.unwrap_or_else(|| {
            slots.push(textures[t]);
            busy_until.push(0);
            slots.len() - 1
        });
        busy_until[slot] = lives[t].1;
        slot_of[t] = slot;
    }
    (slots, slot_of)
}

impl Graph {
    /// The passes for pictures of `picture`, the flow found at `flow_percent` of their size.
    pub(super) fn new(picture: [u32; 2], flow_percent: u32, quality: bool) -> Graph {
        let parts = if quality { 4 } else { 2 };
        let half = parts / 2;
        let flow = flow_size(picture, flow_percent);
        let mut b = Builder { passes: Vec::new(), textures: Vec::new() };
        let level_size = |base: [u32; 2], level: usize| at_least_one(base.map(|s| s >> level));

        let luma: Vec<usize> = (0..LEVELS).flat_map(|l| b.textures(1, level_size(flow, l), Pixel::Luma)).collect();
        // (A thread writes a square of two pixels at the finest level.)
        b.pass(Shader::Luma, vec![Read::Picture { age: 0 }], write(&luma), flow, 64, false);
        let features_of = |level: usize, age: usize| (0..parts).map(move |part| Read::Features { level, part, age });
        let features: [[u32; 2]; LEVELS] = std::array::from_fn(|l| half_up(half_up(level_size(flow, l))));
        for (level, &luma) in luma.iter().enumerate() {
            let (halved, quarter) = (half_up(level_size(flow, level)), features[level]);
            let first = b.textures(half, halved, Pixel::Features);
            let second = b.textures(half, halved, Pixel::Features);
            let third = b.textures(parts, quarter, Pixel::Features);
            let made = (0..parts).map(|part| Write::Features { level, part }).collect();
            b.pass(Shader::Features(0), vec![Read::Texture(luma)], write(&first), halved, 8, false);
            b.pass(Shader::Features(1), read(&first), write(&second), halved, 8, false);
            b.pass(Shader::Features(2), read(&second), write(&third), quarter, 8, false);
            b.pass(Shader::Features(3), read(&third), made, quarter, 8, false);
        }
        let finest = features[0];
        let mut last = b.textures(2, finest, Pixel::Features);
        let reads = (0..KEPT).rev().flat_map(|age| features_of(0, age)).collect();
        b.pass(Shader::Change(0), reads, write(&last), finest, 8, false);
        for step in 1..4 {
            let next = b.textures(2, finest, Pixel::Features);
            b.pass(Shader::Change(step), read(&last), write(&next), finest, 8, false);
            last = next;
        }
        let change: Vec<usize> = (0..6).flat_map(|l| b.textures(1, level_size(finest, l), Pixel::Luma)).collect();
        b.pass(Shader::Change(4), read(&last), write(&change), finest, 32, false);
        let once = b.passes.len();

        let or_nothing = |texture: Option<usize>| texture.map_or(Read::Nothing, Read::Texture);
        let (mut motion, mut second, mut blend): (Option<usize>, Option<usize>, Option<usize>) = (None, None, None);
        for level in (0..LEVELS).rev() {
            let size = features[level];
            let changed = Read::Texture(change[level.min(change.len() - 1)]);
            // The two frames the picture lies between, the earlier first.
            let frames = || features_of(level, 1).chain(features_of(level, 0));
            // (The coarser level's, as they are before this one's are made.)
            let (coarser, coarser_second, coarser_blend) = (motion, second, blend);
            let found = |b: &mut Builder, shader: fn(u8) -> Shader, coarser: Option<usize>| {
                let first = coarser.is_none();
                let mut last = b.textures(3, size, Pixel::Features);
                b.pass(shader(0), frames().chain([or_nothing(coarser)]).collect(), write(&last), size, 8, first);
                for step in 1..4 {
                    let next = b.textures(parts, size, Pixel::Features);
                    b.pass(shader(step), read(&last), write(&next), size, 8, false);
                    last = next;
                }
                let made = b.textures(1, size, Pixel::Motion);
                let reads = read(&last).into_iter().chain([or_nothing(coarser), changed]).collect();
                b.pass(shader(4), reads, write(&made), size, 8, first);
                Some(made[0])
            };
            motion = found(&mut b, Shader::Motion, coarser);
            if level < FINE {
                second = found(&mut b, Shader::Second, coarser_second);
                let first = coarser_blend.is_none();
                let mut last = b.textures(half, size, Pixel::Features);
                let reads = frames().chain([or_nothing(coarser), or_nothing(coarser_second)]).collect();
                b.pass(Shader::Blend(0), reads, write(&last), size, 8, first);
                for step in 1..4 {
                    let next = b.textures(half, size, Pixel::Features);
                    b.pass(Shader::Blend(step), read(&last), write(&next), size, 8, false);
                    last = next;
                }
                let made = b.textures(1, size, Pixel::Motion);
                let reads = read(&last).into_iter().chain([or_nothing(coarser_blend)]).collect();
                b.pass(Shader::Blend(4), reads, write(&made), size, 8, first);
                blend = Some(made[0]);
            }
        }
        let reads = [Read::Picture { age: 1 }, Read::Picture { age: 0 }]
            .into_iter()
            .chain([motion, second, blend].map(or_nothing))
            .collect();
        b.pass(Shader::Picture, reads, vec![Write::Generated], picture, 16, false);

        let Builder { passes, textures } = b;
        let shared = stages(&passes[..once], 0);
        let generated = stages(&passes, once);
        let mut lives = vec![(0, 0); textures.len()];
        for (at, stage) in shared.iter().chain(&generated).enumerate() {
            for &pass in stage {
                for write in &passes[pass].writes {
                    if let Write::Texture(t) = *write {
                        lives[t] = (at, at);
                    }
                }
                for read in &passes[pass].reads {
                    if let Read::Texture(t) = *read {
                        // What every generated picture reads is kept through all of them.
                        let again = lives[t].0 < shared.len() && at >= shared.len();
                        lives[t].1 = if again { usize::MAX } else { lives[t].1.max(at) };
                    }
                }
            }
        }
        let (slots, slot_of) = share(&textures, &lives);
        Graph {
            passes,
            shared,
            generated,
            #[cfg(test)]
            textures,
            slots,
            slot_of,
            features,
            parts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SIZES: [[u32; 2]; 5] = [[1920, 1080], [1280, 720], [3440, 1440], [3840, 2160], [100, 60]];

    fn every_graph() -> impl Iterator<Item = (String, bool, Graph)> {
        SIZES.into_iter().flat_map(|size| {
            [100, 75, 50].into_iter().flat_map(move |flow| {
                [false, true].map(|quality| (format!("{size:?} {flow}% quality {quality}"), quality, Graph::new(size, flow, quality)))
            })
        })
    }

    #[test]
    fn every_pass_gives_its_program_what_it_declares() {
        for (name, quality, graph) in every_graph() {
            for pass in &graph.passes {
                let wanted = pass.shader.interface(quality);
                assert_eq!((pass.reads.len(), pass.writes.len()), (wanted.textures, wanted.storage), "{name} {:?}", pass.shader);
            }
        }
    }

    /// Runs the stages as the card would, with what each slot holds: every read finds what its pass means, though
    /// slots are shared, and no pass of a stage writes what another of it reads or writes.
    #[test]
    fn shared_textures_hold_what_is_read_from_them() {
        for (name, _, graph) in every_graph() {
            let mut holds: HashMap<usize, usize> = HashMap::new();
            let mut run = |stages: &[Stage]| {
                for stage in stages {
                    for &pass in stage {
                        for read in &graph.passes[pass].reads {
                            if let Read::Texture(t) = *read {
                                assert_eq!(holds.get(&graph.slot_of[t]), Some(&t), "{name} {:?}", graph.passes[pass].shader);
                            }
                        }
                    }
                    let mut written = Vec::new();
                    for &pass in stage {
                        for write in &graph.passes[pass].writes {
                            if let Write::Texture(t) = *write {
                                let slot = graph.slot_of[t];
                                assert!(!written.contains(&slot), "{name}: two writes of a slot in a stage");
                                assert_eq!(graph.slots[slot], graph.textures[t], "{name}");
                                written.push(slot);
                                holds.insert(slot, t);
                            }
                        }
                    }
                    for &pass in stage {
                        for read in &graph.passes[pass].reads {
                            if let Read::Texture(t) = *read {
                                assert!(!written.contains(&graph.slot_of[t]), "{name}: read and written in a stage");
                            }
                        }
                    }
                }
            };
            // Two frames of the title's, two pictures generated to each.
            for _ in 0..2 {
                run(&graph.shared);
                run(&graph.generated);
                run(&graph.generated);
            }
            let in_stages: usize = graph.shared.iter().chain(&graph.generated).map(Vec::len).sum();
            assert_eq!(in_stages, graph.passes.len(), "{name}");
        }
    }

    #[test]
    fn features_of_this_frame_are_written_a_stage_before_they_are_read() {
        for (name, _, graph) in every_graph() {
            let mut written = Vec::new();
            for stage in graph.shared.iter().chain(&graph.generated) {
                for &pass in stage {
                    for read in &graph.passes[pass].reads {
                        if let Read::Features { level, part, age: 0 } = *read {
                            assert!(written.contains(&(level, part)), "{name}: level {level} part {part}");
                        }
                    }
                }
                for &pass in stage {
                    for write in &graph.passes[pass].writes {
                        if let Write::Features { level, part } = *write {
                            written.push((level, part));
                        }
                    }
                }
            }
            assert_eq!(written.len(), LEVELS * graph.parts, "{name}");
        }
    }

    #[test]
    fn the_sizes_are_the_models_at_1080p() {
        let graph = Graph::new([1920, 1080], 100, false);
        // A quarter of each level, rounded up twice: 1080 >> 3 is 135, then 68, then 34.
        assert_eq!(graph.features[0], [480, 270]);
        assert_eq!(graph.features[3], [60, 34]);
        assert_eq!(graph.features[6], [8, 4]);
        assert_eq!(graph.passes[0].groups, [30, 17]);
        let last = graph.passes.last().unwrap();
        assert_eq!((last.shader, last.groups), (Shader::Picture, [120, 68]));
        assert_eq!(Graph::new([1920, 1080], 50, false).features[0], [240, 135]);
    }

    #[test]
    fn the_passes_are_34_a_frame_and_66_a_generated_picture() {
        for (name, _, graph) in every_graph() {
            let count = |stages: &[Stage]| stages.iter().map(Vec::len).sum::<usize>();
            assert_eq!((count(&graph.shared), count(&graph.generated)), (34, 66), "{name}");
            // Side by side: the seven levels' features, and at each fine level the three chains.
            assert_eq!((graph.shared.len(), graph.generated.len()), (10, 36), "{name}");
        }
    }

    #[test]
    fn sharing_saves_memory() {
        for (name, _, graph) in every_graph() {
            let bytes = |textures: &[Texture]| -> u64 {
                let of = |pixel| match pixel {
                    Pixel::Luma => 1,
                    Pixel::Features => 4,
                    Pixel::Motion => 8,
                };
                textures.iter().map(|t| u64::from(t.size[0]) * u64::from(t.size[1]) * of(t.pixel)).sum()
            };
            let (alone, shared) = (bytes(&graph.textures), bytes(&graph.slots));
            assert!(shared * 4 < alone * 3, "{name}: {shared} of {alone} bytes");
        }
    }
}
