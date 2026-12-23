// The entries of `by_hash::WAVE32_ON_RDNA`: data only, read by the code there (which says what
// an entry means); not part of the translator's identity (`crate::sources`): each
// program's cache key takes what applies to it (`crate::emit::rules_for`).
//
// Each translates in its first, plain form for a host of 32-lane waves (no whole-wave,
// local-wave or lane-pair form: `lower` lowers its cross-lane code for 32 lanes exactly, as on
// a host limited to 32 lanes), and RADV's counts on the 780M (gfx1103, ACO, RADV 26.3) with
// the 32-lane form against the 64-lane one:
&[
    // 1368 -> 1254 instructions, 128 VGPRs either way (8 waves of 32 = 4 of 64).
    0xfd46_5200_3220_8bed,
    // 2365 -> 2230 instructions, 61 -> 51 spilled SGPRs, 128 -> 112 VGPRs: 9 waves of 32
    // (288 lanes) against 4 of 64 (256 lanes).
    0xa64f_464c_720e_baed,
]
