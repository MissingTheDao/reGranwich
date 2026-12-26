# c2rs call table of the port: game functions whose callers go through hand-written code
{
 '0041c0f0': ('crate::start::front_end(mem, sim, out)', [], 'uint'),   # the menu: the launcher may have chosen already (port/sim/src/start.rs)
 '00424021': ('crate::depthsort::by_depth(mem, {0}, {1})', ['uint', 'int'], None),   # the depth sort inside 0x424020, written by hand (refpatches/00424020.rp)
}
