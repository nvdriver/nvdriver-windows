// Generated from original580.178.04 RM GV100 tables; see reports/gpu-gv100-tables.json.
use super::{ChildOrder,ChildPresence};
pub static ORDER:[ChildOrder;100]=[
 ChildOrder{class_id:0x5dc772,flags:0xf}, // OBJVBIOS
 ChildOrder{class_id:0x9798cc,flags:0xf}, // ConfidentialCompute
 ChildOrder{class_id:0x261ee8,flags:0xf}, // Spdm
 ChildOrder{class_id:0x78baa3,flags:0xf}, // class_78baa3
 ChildOrder{class_id:0xba06f5,flags:0xf}, // Pxuc
 ChildOrder{class_id:0xd1c956,flags:0xf}, // OBJBIF
 ChildOrder{class_id:0xdbe523,flags:0xf}, // KernelBif
 ChildOrder{class_id:0x2487e2,flags:0xf}, // Nne
 ChildOrder{class_id:0x7e80a2,flags:0xf}, // NvDebugDump
 ChildOrder{class_id:0xbcadd3,flags:0xf}, // ClockManager
 ChildOrder{class_id:0x894574,flags:0xf}, // Pmgr
 ChildOrder{class_id:0xa68120,flags:0xf}, // OBJVOLT
 ChildOrder{class_id:0x9aad0e,flags:0xf}, // OBJMC
 ChildOrder{class_id:0x3827ff,flags:0xf}, // KernelMc
 ChildOrder{class_id:0x4c57c4,flags:0xf}, // PrivRing
 ChildOrder{class_id:0x5ca633,flags:0xf}, // SwIntr
 ChildOrder{class_id:0xc06e44,flags:0xf}, // Intr
 ChildOrder{class_id:0x9ddede,flags:0xf}, // OBJTMR
 ChildOrder{class_id:0x6c1e56,flags:0xf}, // Therm
 ChildOrder{class_id:0xbb32b9,flags:0xf}, // OBJHSHUBMANAGER
 ChildOrder{class_id:0x5b3331,flags:0xf}, // Hshub
 ChildOrder{class_id:0x174e21,flags:0xf}, // MemorySystem
 ChildOrder{class_id:0x7faff1,flags:0xf}, // KernelMemorySystem
 ChildOrder{class_id:0x22ad47,flags:0xf}, // MemoryManager
 ChildOrder{class_id:0x790a3c,flags:0xf}, // Nvlink
 ChildOrder{class_id:0xce6818,flags:0xf}, // KernelNvlink
 ChildOrder{class_id:0xa576e2,flags:0xf}, // OBJHDACODEC
 ChildOrder{class_id:0xd7a41d,flags:0xf}, // OBJGMMU
 ChildOrder{class_id:0x29362f,flags:0xf}, // KernelGmmu
 ChildOrder{class_id:0xdf8918,flags:0xf}, // OBJVMMU
 ChildOrder{class_id:0x2f36c9,flags:0xf}, // KernelSec2
 ChildOrder{class_id:0x311d4e,flags:0xf}, // KernelGsp
 ChildOrder{class_id:0xcc4c31,flags:0xf}, // OBJBUS
 ChildOrder{class_id:0xd2ac57,flags:0xf}, // KernelBus
 ChildOrder{class_id:0x9a25e4,flags:0xe}, // OBJLSFM
 ChildOrder{class_id:0xdb32a1,flags:0xe}, // OBJACR
 ChildOrder{class_id:0xf3d722,flags:0xe}, // Pmu
 ChildOrder{class_id:0xab9d7d,flags:0xe}, // KernelPmu
 ChildOrder{class_id:0xda3de4,flags:0xf}, // Gsp
 ChildOrder{class_id:0xd39158,flags:0xf}, // OBJFSP
 ChildOrder{class_id:0x87fb96,flags:0xf}, // KernelFsp
 ChildOrder{class_id:0x8a20bf,flags:0xf}, // OBJFBFLCN
 ChildOrder{class_id:0x112230,flags:0xe}, // Lpwr
 ChildOrder{class_id:0x4507c4,flags:0xe}, // GCX
 ChildOrder{class_id:0xed0b65,flags:0xe}, // Perf
 ChildOrder{class_id:0xc53a57,flags:0xe}, // KernelPerf
 ChildOrder{class_id:0x4a89e4,flags:0xf}, // class_4a89e4
 ChildOrder{class_id:0xd1755e,flags:0x8}, // OBJDISP
 ChildOrder{class_id:0x55952e,flags:0x8}, // KernelDisplay
 ChildOrder{class_id:0xd3bfb4,flags:0x8}, // OBJHDA
 ChildOrder{class_id:0xadd018,flags:0x8}, // Fan
 ChildOrder{class_id:0x899e48,flags:0xf}, // VirtMemAllocator
 ChildOrder{class_id:0xa9fc13,flags:0xf}, // KernelHFRP
 ChildOrder{class_id:0xd1755e,flags:0x1}, // OBJDISP
 ChildOrder{class_id:0x55952e,flags:0x1}, // KernelDisplay
 ChildOrder{class_id:0xd3bfb4,flags:0x1}, // OBJHDA
 ChildOrder{class_id:0xadd018,flags:0x1}, // Fan
 ChildOrder{class_id:0x2f465a,flags:0xf}, // GraphicsManager
 ChildOrder{class_id:0xfd75d0,flags:0xf}, // MIGManager
 ChildOrder{class_id:0x1c1bf,flags:0xf}, // KernelMIGManager
 ChildOrder{class_id:0xd22179,flags:0xf}, // KernelGraphicsManager
 ChildOrder{class_id:0xd334df,flags:0xf}, // Graphics
 ChildOrder{class_id:0xea3fa9,flags:0xf}, // KernelGraphics
 ChildOrder{class_id:0x9a25e4,flags:0x1}, // OBJLSFM
 ChildOrder{class_id:0xdb32a1,flags:0x1}, // OBJACR
 ChildOrder{class_id:0xe1639,flags:0xf}, // OBJINFOROM
 ChildOrder{class_id:0xf3d722,flags:0x1}, // Pmu
 ChildOrder{class_id:0xab9d7d,flags:0x1}, // KernelPmu
 ChildOrder{class_id:0x112230,flags:0x1}, // Lpwr
 ChildOrder{class_id:0x4507c4,flags:0x1}, // GCX
 ChildOrder{class_id:0xed0b65,flags:0x1}, // Perf
 ChildOrder{class_id:0xc53a57,flags:0x1}, // KernelPerf
 ChildOrder{class_id:0x8f99e1,flags:0xf}, // OBJBSP
 ChildOrder{class_id:0x8dd911,flags:0xf}, // OBJCIPHER
 ChildOrder{class_id:0xd1755e,flags:0x6}, // OBJDISP
 ChildOrder{class_id:0x55952e,flags:0x6}, // KernelDisplay
 ChildOrder{class_id:0xd3bfb4,flags:0x6}, // OBJHDA
 ChildOrder{class_id:0xadd018,flags:0x6}, // Fan
 ChildOrder{class_id:0x793ceb,flags:0xf}, // OBJCE
 ChildOrder{class_id:0x242aca,flags:0xf}, // KernelCE
 ChildOrder{class_id:0xe97b6c,flags:0xf}, // OBJMSENC
 ChildOrder{class_id:0x2b3a54,flags:0xf}, // OBJNVJPG
 ChildOrder{class_id:0xdd7bab,flags:0xf}, // OBJOFA
 ChildOrder{class_id:0x28c408,flags:0xf}, // OBJSEC2
 ChildOrder{class_id:0xf3e155,flags:0xf}, // KernelFifo
 ChildOrder{class_id:0xb02365,flags:0xf}, // OBJFIFO
 ChildOrder{class_id:0xfd2ab9,flags:0xf}, // OBJDPAUX
 ChildOrder{class_id:0xf9a17d,flags:0xf}, // OBJUVM
 ChildOrder{class_id:0xdd19be,flags:0x3}, // OBJGPULOG
 ChildOrder{class_id:0x2b424b,flags:0xf}, // OBJGPUMON
 ChildOrder{class_id:0xdd19be,flags:0xc}, // OBJGPULOG
 ChildOrder{class_id:0xc8c00f,flags:0xf}, // KernelHwpm
 ChildOrder{class_id:0x97e43b,flags:0xf}, // OBJHWPM
 ChildOrder{class_id:0x95a6f5,flags:0xf}, // OBJSWENG
 ChildOrder{class_id:0x20fd5a,flags:0xf}, // OBJGRIDDISPLAYLESS
 ChildOrder{class_id:0x76a297,flags:0xf}, // class_76a297
 ChildOrder{class_id:0x5d5b68,flags:0xf}, // KernelCcu
 ChildOrder{class_id:0x4f32fd,flags:0xf}, // class_4f32fd
 ChildOrder{class_id:0x927969,flags:0xf}, // KernelGsplite
 ChildOrder{class_id:0x38e80e,flags:0xf}, // class_38e80e
];
pub static PRESENT:[ChildPresence;75]=[
 ChildPresence{class_id:0xd73cf9,concrete_class_id:0xd73cf9,instances:1,object_bytes:0x118}, // Jtag _nv002991rm
 ChildPresence{class_id:0x95ba71,concrete_class_id:0x95ba71,instances:1,object_bytes:0x318}, // OBJFUSE _nv003106rm
 ChildPresence{class_id:0x45da4a,concrete_class_id:0x45da4a,instances:1,object_bytes:0x350}, // OBJSEQ _nv003158rm
 ChildPresence{class_id:0x9d93b2,concrete_class_id:0x9d93b2,instances:1,object_bytes:0x528}, // GpuMutexMgr _nv002959rm
 ChildPresence{class_id:0x9ddede,concrete_class_id:0x9ddede,instances:1,object_bytes:0x2530}, // OBJTMR _nv003164rm
 ChildPresence{class_id:0x2f465a,concrete_class_id:0x2f465a,instances:1,object_bytes:0x698}, // GraphicsManager _nv002965rm
 ChildPresence{class_id:0xfd75d0,concrete_class_id:0xfd75d0,instances:1,object_bytes:0x2e8}, // MIGManager _nv003046rm
 ChildPresence{class_id:0x1c1bf,concrete_class_id:0x1c1bf,instances:1,object_bytes:0x3ef8}, // KernelMIGManager _nv003022rm
 ChildPresence{class_id:0xd22179,concrete_class_id:0xd22179,instances:1,object_bytes:0x3e8}, // KernelGraphicsManager _nv003012rm
 ChildPresence{class_id:0x5dc772,concrete_class_id:0x5dc772,instances:1,object_bytes:0x1748}, // OBJVBIOS _nv003168rm
 ChildPresence{class_id:0xf931d4,concrete_class_id:0xf931d4,instances:1,object_bytes:0xb58}, // OBJDCB _nv003092rm
 ChildPresence{class_id:0x5c7b5,concrete_class_id:0x5c7b5,instances:1,object_bytes:0x39a8}, // OBJGPIO _nv003108rm
 ChildPresence{class_id:0x48e035,concrete_class_id:0x48e035,instances:1,object_bytes:0x1008}, // I2c _nv002977rm
 ChildPresence{class_id:0x824313,concrete_class_id:0x824313,instances:1,object_bytes:0x468}, // Spi _nv003265rm
 ChildPresence{class_id:0x4888db,concrete_class_id:0x4888db,instances:1,object_bytes:0x2c0}, // KernelRc _nv003028rm
 ChildPresence{class_id:0x42d150,concrete_class_id:0x42d150,instances:1,object_bytes:0x3e8}, // OBJRC _nv003149rm
 ChildPresence{class_id:0xbbc45d,concrete_class_id:0xbbc45d,instances:1,object_bytes:0x3e0}, // Stereo _nv003268rm
 ChildPresence{class_id:0xc06e44,concrete_class_id:0xc06e44,instances:1,object_bytes:0x27a0}, // Intr _nv002987rm
 ChildPresence{class_id:0xe1639,concrete_class_id:0xe1639,instances:1,object_bytes:0x1fa8}, // OBJINFOROM _nv003130rm
 ChildPresence{class_id:0x7e80a2,concrete_class_id:0x7e80a2,instances:1,object_bytes:0x110}, // NvDebugDump _nv003075rm
 ChildPresence{class_id:0x12018b,concrete_class_id:0x12018b,instances:1,object_bytes:0x188}, // SMDebugger _nv003257rm
 ChildPresence{class_id:0xdd19be,concrete_class_id:0xdd19be,instances:1,object_bytes:0x110}, // OBJGPULOG _nv003112rm
 ChildPresence{class_id:0x2b424b,concrete_class_id:0x2b424b,instances:1,object_bytes:0x100}, // OBJGPUMON _nv003114rm
 ChildPresence{class_id:0x95a6f5,concrete_class_id:0x95a6f5,instances:1,object_bytes:0x100}, // OBJSWENG _nv003161rm
 ChildPresence{class_id:0xf9a17d,concrete_class_id:0xf9a17d,instances:1,object_bytes:0x238}, // OBJUVM _nv003166rm
 ChildPresence{class_id:0xdb32a1,concrete_class_id:0xdb32a1,instances:1,object_bytes:0x538}, // OBJACR _nv003082rm
 ChildPresence{class_id:0xd1c956,concrete_class_id:0xd1c956,instances:1,object_bytes:0x12d8}, // OBJBIF _nv003083rm
 ChildPresence{class_id:0xdbe523,concrete_class_id:0xdbe523,instances:1,object_bytes:0x23e8}, // KernelBif _nv002992rm
 ChildPresence{class_id:0x8f99e1,concrete_class_id:0x8f99e1,instances:1,object_bytes:0x4f8}, // OBJBSP _nv003085rm
 ChildPresence{class_id:0xcc4c31,concrete_class_id:0xcc4c31,instances:1,object_bytes:0x670}, // OBJBUS _nv003086rm
 ChildPresence{class_id:0xd2ac57,concrete_class_id:0xd2ac57,instances:1,object_bytes:0xad10}, // KernelBus _nv002993rm
 ChildPresence{class_id:0x793ceb,concrete_class_id:0x793ceb,instances:9,object_bytes:0x5b0}, // OBJCE _nv003087rm
 ChildPresence{class_id:0x242aca,concrete_class_id:0x242aca,instances:9,object_bytes:0x268}, // KernelCE _nv002994rm
 ChildPresence{class_id:0x8dd911,concrete_class_id:0x8dd911,instances:1,object_bytes:0x5a0}, // OBJCIPHER _nv003088rm
 ChildPresence{class_id:0xbcadd3,concrete_class_id:0xbcadd3,instances:1,object_bytes:0x1ec8}, // ClockManager _nv002891rm
 ChildPresence{class_id:0xd1755e,concrete_class_id:0xd1755e,instances:1,object_bytes:0x580e0}, // OBJDISP _nv003095rm
 ChildPresence{class_id:0x55952e,concrete_class_id:0x55952e,instances:1,object_bytes:0x368}, // KernelDisplay _nv003004rm
 ChildPresence{class_id:0x899e48,concrete_class_id:0x899e48,instances:1,object_bytes:0x138}, // VirtMemAllocator _nv003296rm
 ChildPresence{class_id:0xfd2ab9,concrete_class_id:0xfd2ab9,instances:1,object_bytes:0x6c0}, // OBJDPAUX _nv003098rm
 ChildPresence{class_id:0xadd018,concrete_class_id:0xadd018,instances:1,object_bytes:0x1928}, // Fan _nv002934rm
 ChildPresence{class_id:0xbb32b9,concrete_class_id:0xbb32b9,instances:1,object_bytes:0x138}, // OBJHSHUBMANAGER _nv003127rm
 ChildPresence{class_id:0x5b3331,concrete_class_id:0x5b3331,instances:1,object_bytes:0x308}, // Hshub _nv002976rm
 ChildPresence{class_id:0x174e21,concrete_class_id:0x174e21,instances:1,object_bytes:0x8da0}, // MemorySystem _nv003061rm
 ChildPresence{class_id:0x7faff1,concrete_class_id:0x7faff1,instances:1,object_bytes:0x518}, // KernelMemorySystem _nv003024rm
 ChildPresence{class_id:0x22ad47,concrete_class_id:0x22ad47,instances:1,object_bytes:0xd10}, // MemoryManager _nv003058rm
 ChildPresence{class_id:0x8a20bf,concrete_class_id:0x8a20bf,instances:1,object_bytes:0x288}, // OBJFBFLCN _nv003101rm
 ChildPresence{class_id:0xf3e155,concrete_class_id:0xf3e155,instances:1,object_bytes:0x740}, // KernelFifo _nv003006rm
 ChildPresence{class_id:0xb02365,concrete_class_id:0xb02365,instances:1,object_bytes:0x8a0}, // OBJFIFO _nv003103rm
 ChildPresence{class_id:0xd7a41d,concrete_class_id:0xd7a41d,instances:1,object_bytes:0x900}, // OBJGMMU _nv003107rm
 ChildPresence{class_id:0x29362f,concrete_class_id:0x29362f,instances:1,object_bytes:0x6730}, // KernelGmmu _nv003008rm
 ChildPresence{class_id:0xd334df,concrete_class_id:0xd334df,instances:1,object_bytes:0x45f8}, // Graphics _nv002962rm
 ChildPresence{class_id:0xea3fa9,concrete_class_id:0xea3fa9,instances:1,object_bytes:0x580}, // KernelGraphics _nv003009rm
 ChildPresence{class_id:0xd3bfb4,concrete_class_id:0xd3bfb4,instances:1,object_bytes:0x178}, // OBJHDA _nv003120rm
 ChildPresence{class_id:0xa576e2,concrete_class_id:0xa576e2,instances:1,object_bytes:0x228}, // OBJHDACODEC _nv003121rm
 ChildPresence{class_id:0xc8c00f,concrete_class_id:0xc8c00f,instances:1,object_bytes:0x150}, // KernelHwpm _nv003020rm
 ChildPresence{class_id:0x97e43b,concrete_class_id:0x97e43b,instances:1,object_bytes:0x8e8}, // OBJHWPM _nv003128rm
 ChildPresence{class_id:0x4507c4,concrete_class_id:0x4507c4,instances:1,object_bytes:0x8d0}, // GCX _nv002941rm
 ChildPresence{class_id:0x112230,concrete_class_id:0x112230,instances:1,object_bytes:0x1230}, // Lpwr _nv003037rm
 ChildPresence{class_id:0x9a25e4,concrete_class_id:0x9a25e4,instances:1,object_bytes:0x1c8}, // OBJLSFM _nv003134rm
 ChildPresence{class_id:0x9aad0e,concrete_class_id:0x9aad0e,instances:1,object_bytes:0x1d8}, // OBJMC _nv003135rm
 ChildPresence{class_id:0x3827ff,concrete_class_id:0x3827ff,instances:1,object_bytes:0x110}, // KernelMc _nv003023rm
 ChildPresence{class_id:0x4c57c4,concrete_class_id:0x4c57c4,instances:1,object_bytes:0x200}, // PrivRing _nv003233rm
 ChildPresence{class_id:0x5ca633,concrete_class_id:0x5ca633,instances:1,object_bytes:0x190}, // SwIntr _nv003271rm
 ChildPresence{class_id:0xe97b6c,concrete_class_id:0xe97b6c,instances:3,object_bytes:0x340}, // OBJMSENC _nv003136rm
 ChildPresence{class_id:0xce6818,concrete_class_id:0xce6818,instances:1,object_bytes:0x16b8}, // KernelNvlink _nv003025rm
 ChildPresence{class_id:0x790a3c,concrete_class_id:0x790a3c,instances:1,object_bytes:0x32338}, // Nvlink _nv003081rm
 ChildPresence{class_id:0xed0b65,concrete_class_id:0xed0b65,instances:1,object_bytes:0x8f228}, // Perf _nv003183rm
 ChildPresence{class_id:0xc53a57,concrete_class_id:0xc53a57,instances:1,object_bytes:0x128}, // KernelPerf _nv003026rm
 ChildPresence{class_id:0x894574,concrete_class_id:0x894574,instances:1,object_bytes:0x2a18}, // Pmgr _nv003195rm
 ChildPresence{class_id:0xf3d722,concrete_class_id:0x5dfed5,instances:1,object_bytes:0x18e8}, // Pmu _nv003200rm
 ChildPresence{class_id:0xab9d7d,concrete_class_id:0xab9d7d,instances:1,object_bytes:0x1ef0}, // KernelPmu _nv003027rm
 ChildPresence{class_id:0x28c408,concrete_class_id:0x28c408,instances:1,object_bytes:0x10e0}, // OBJSEC2 _nv003157rm
 ChildPresence{class_id:0x6c1e56,concrete_class_id:0x6c1e56,instances:1,object_bytes:0x7798}, // Therm _nv003277rm
 ChildPresence{class_id:0xa68120,concrete_class_id:0xa68120,instances:1,object_bytes:0xc40}, // OBJVOLT _nv003173rm
 ChildPresence{class_id:0x20fd5a,concrete_class_id:0x20fd5a,instances:1,object_bytes:0x130}, // OBJGRIDDISPLAYLESS _nv003115rm
];

pub static INIT_DESCRIPTORS:[u32;81]=[0x5dc77200,0xd1c95600,0xdbe52300,0x7e80a200,0xbcadd300,0x89457400,0xa6812000,0x9aad0e00,0x3827ff00,0x4c57c400,0x5ca63300,0xc06e4400,0x9ddede00,0x6c1e5600,0xbb32b900,0x5b333100,0x174e2100,0x7faff100,0x22ad4700,0x790a3c00,0xce681800,0xa576e200,0xd7a41d00,0x29362f00,0xcc4c3100,0xd2ac5700,0x8a20bf00,0x899e4800,0xd1755e00,0x55952e00,0xd3bfb400,0xadd01800,0x2f465a00,0xfd75d000,0x1c1bf00,0xd2217900,0xd334df00,0xea3fa900,0x9a25e400,0xdb32a100,0xe163900,0xf3d72200,0xab9d7d00,0x11223000,0x4507c400,0xed0b6500,0xc53a5700,0x8f99e100,0x8dd91100,0x793ceb00,0x793ceb01,0x793ceb02,0x793ceb03,0x793ceb04,0x793ceb05,0x793ceb06,0x793ceb07,0x793ceb08,0x242aca00,0x242aca01,0x242aca02,0x242aca03,0x242aca04,0x242aca05,0x242aca06,0x242aca07,0x242aca08,0xe97b6c00,0xe97b6c01,0xe97b6c02,0x28c40800,0xf3e15500,0xb0236500,0xfd2ab900,0xf9a17d00,0xdd19be00,0x2b424b00,0xc8c00f00,0x97e43b00,0x95a6f500,0x20fd5a00];
pub static LOAD_DESCRIPTORS:[u32;81]=[0x5dc77200,0xd1c95600,0xdbe52300,0x7e80a200,0xbcadd300,0x89457400,0xa6812000,0x9aad0e00,0x3827ff00,0x4c57c400,0x5ca63300,0xc06e4400,0x9ddede00,0x6c1e5600,0xbb32b900,0x5b333100,0x174e2100,0x7faff100,0x22ad4700,0x790a3c00,0xce681800,0xa576e200,0xd7a41d00,0x29362f00,0xcc4c3100,0xd2ac5700,0x9a25e400,0xdb32a100,0xf3d72200,0xab9d7d00,0x8a20bf00,0x11223000,0x4507c400,0xed0b6500,0xc53a5700,0x899e4800,0x2f465a00,0xfd75d000,0x1c1bf00,0xd2217900,0xd334df00,0xea3fa900,0xe163900,0x8f99e100,0x8dd91100,0xd1755e00,0x55952e00,0xd3bfb400,0xadd01800,0x793ceb00,0x793ceb01,0x793ceb02,0x793ceb03,0x793ceb04,0x793ceb05,0x793ceb06,0x793ceb07,0x793ceb08,0x242aca00,0x242aca01,0x242aca02,0x242aca03,0x242aca04,0x242aca05,0x242aca06,0x242aca07,0x242aca08,0xe97b6c00,0xe97b6c01,0xe97b6c02,0x28c40800,0xf3e15500,0xb0236500,0xfd2ab900,0xf9a17d00,0xdd19be00,0x2b424b00,0xc8c00f00,0x97e43b00,0x95a6f500,0x20fd5a00];
pub static UNLOAD_DESCRIPTORS:[u32;81]=[0x20fd5a00,0x95a6f500,0x97e43b00,0xc8c00f00,0xdd19be00,0x2b424b00,0xf9a17d00,0xfd2ab900,0xb0236500,0xf3e15500,0x28c40800,0xe97b6c02,0xe97b6c01,0xe97b6c00,0x242aca08,0x242aca07,0x242aca06,0x242aca05,0x242aca04,0x242aca03,0x242aca02,0x242aca01,0x242aca00,0x793ceb08,0x793ceb07,0x793ceb06,0x793ceb05,0x793ceb04,0x793ceb03,0x793ceb02,0x793ceb01,0x793ceb00,0xadd01800,0xd3bfb400,0x55952e00,0xd1755e00,0x8dd91100,0x8f99e100,0xe163900,0xea3fa900,0xd334df00,0xd2217900,0x1c1bf00,0xfd75d000,0x2f465a00,0x899e4800,0xc53a5700,0xed0b6500,0x4507c400,0x11223000,0x8a20bf00,0xab9d7d00,0xf3d72200,0xdb32a100,0x9a25e400,0xd2ac5700,0xcc4c3100,0x29362f00,0xd7a41d00,0xa576e200,0xce681800,0x790a3c00,0x22ad4700,0x7faff100,0x174e2100,0x5b333100,0xbb32b900,0x6c1e5600,0x9ddede00,0xc06e4400,0x5ca63300,0x4c57c400,0x3827ff00,0x9aad0e00,0xa6812000,0x89457400,0xbcadd300,0x7e80a200,0xdbe52300,0xd1c95600,0x5dc77200];
pub static DESTROY_DESCRIPTORS:[u32;81]=[0x20fd5a00,0x95a6f500,0x97e43b00,0xc8c00f00,0xdd19be00,0x2b424b00,0xf9a17d00,0xfd2ab900,0xb0236500,0xf3e15500,0x28c40800,0xe97b6c02,0xe97b6c01,0xe97b6c00,0x242aca08,0x242aca07,0x242aca06,0x242aca05,0x242aca04,0x242aca03,0x242aca02,0x242aca01,0x242aca00,0x793ceb08,0x793ceb07,0x793ceb06,0x793ceb05,0x793ceb04,0x793ceb03,0x793ceb02,0x793ceb01,0x793ceb00,0x8dd91100,0x8f99e100,0xe163900,0xea3fa900,0xd334df00,0xd2217900,0x1c1bf00,0xfd75d000,0x2f465a00,0x899e4800,0xadd01800,0xd3bfb400,0x55952e00,0xd1755e00,0xc53a5700,0xed0b6500,0x4507c400,0x11223000,0x8a20bf00,0xab9d7d00,0xf3d72200,0xdb32a100,0x9a25e400,0xd2ac5700,0xcc4c3100,0x29362f00,0xd7a41d00,0xa576e200,0xce681800,0x790a3c00,0x22ad4700,0x7faff100,0x174e2100,0x5b333100,0xbb32b900,0x6c1e5600,0x9ddede00,0xc06e4400,0x5ca63300,0x4c57c400,0x3827ff00,0x9aad0e00,0xa6812000,0x89457400,0xbcadd300,0x7e80a200,0xdbe52300,0xd1c95600,0x5dc77200];
