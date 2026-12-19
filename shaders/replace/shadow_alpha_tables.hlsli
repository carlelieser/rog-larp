// shadow_alpha_tables.hlsli: the three title buffers the alpha test of a non-opaque shadow caster reads, found once
// for a ray: shared by the RTShadowTrace32 replacements and by those of the other programs whose shadow rays run
// the same test (17829ac71aab4e8d, afeea48bbb9913ad, a1b20bc47e3c9597, e8c962358d862e3f).
//
// The console's walk reads the buffers' descriptors again for every candidate. They are at fixed places of one table
// (+0x100, +0x20 and +0x2a0 of the table at `table`), so no candidate and no ray changes them, and nothing the
// programs write is in the lists they are read from: one read before a trace gives each candidate what its own would.
// They are read here and not in the body, which stands in a loop over Proceed(), where a compiler may keep them. Read
// them next to each trace, not once for the thread: six scalar registers held through a whole program make it spill.
//
// Include it after `table_lists` (t252), `view_shifts` (t253) and view_heap_layout.hlsli.

struct ShadowAlphaTables
{
    uint records;          // +0x100: a record of 116 bytes a geometry: its flags, its alpha reference
    uint records_shift;
    uint materials;        // +0x20: 68 bytes a material: its texture, its first UV transform
    uint materials_shift;
    uint transforms;       // +0x2a0: 32 bytes a UV transform, two rows of four floats
    uint transforms_shift;
};

// The heap slot of the buffer view at byte `at` of the table lists' bytes, and the bytes its raw view begins early.
void shadow_alpha_view(uint at, out uint slot, out uint shift)
{
    uint listed = table_lists.Load(min((at >> 5u) << 2u, 2147483584u));
    slot = min(listed, NULL_SLOT);
    shift = view_shifts.Load(min(listed, 2097151u) << 2u);
}

ShadowAlphaTables shadow_alpha_tables(uint table)
{
    ShadowAlphaTables t;
    shadow_alpha_view(table + 256u, t.records, t.records_shift);
    shadow_alpha_view(table + 32u, t.materials, t.materials_shift);
    shadow_alpha_view(table + 672u, t.transforms, t.transforms_shift);
    return t;
}
