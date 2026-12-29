// Original instruction-emulation cases. Missing queue is constructor-rejected.
pub type Vector = (usize, usize, u32, u32, usize, bool);
#[rustfmt::skip]
pub const VECTORS: &[Vector] = &[
(0,0,0,0,0,true),
(2,0,0,0,0,true),
(3,0,0,0,0,true),
(3,1,0,64,2,false),
(3,2,0,64,1,false),
(2,0,85,85,0,true),
];
