// The entries of `by_hash::WAVE32_ON_RDNA`: data only, read by the code there (which says what
// an entry means); not part of the translator's identity (`crate::sources`): each
// program's cache key takes what applies to it (`crate::emit::rules_for`).
//
// Each with the exact form that takes it to 32 lanes, and RADV's counts on the 780M (gfx1103,
// ACO, RADV 26.3) with the 32-lane form against the 64-lane one:
&[
    // The wave-wide form (the per-lane branches around its cross-lane code taken by the whole
    // console wave, the two host waves exchanging through group memory): 30927 -> 29579
    // instructions, 1186 -> 365 spilled SGPRs (lane masks of half the width), 168 -> 160
    // VGPRs: 6 waves of 32 against 3 of 64, the same 192 lanes.
    0xa53a_7977_fe76_2268,
    // CS_IrradianceCache_ShadeSecondary: Shade's code at other offsets ([`WHOLE`]), the same
    // wave-wide form (exact on 32 lanes, as the form survey of the lighting phase's programs
    // finds): 28459 -> 27060 instructions, 1182 -> 282 spilled SGPRs, 168 -> 144 VGPRs: 7 waves
    // of 32 (224 lanes) against 3 of 64 (192 lanes).
    0xbe14_e72d_8636_2031,
    // The plain form (`lower` lowers the cross-lane code for 32 lanes exactly, as on a host
    // limited to 32 lanes) for the two below.
    // 1368 -> 1254 instructions, 128 VGPRs either way (8 waves of 32 = 4 of 64).
    0xfd46_5200_3220_8bed,
    // 2365 -> 2230 instructions, 61 -> 51 spilled SGPRs, 128 -> 112 VGPRs: 9 waves of 32
    // (288 lanes) against 4 of 64 (256 lanes).
    0xa64f_464c_720e_baed,
]
