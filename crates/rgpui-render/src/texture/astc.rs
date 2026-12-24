//! ASTC（Adaptive Scalable Texture Compression）2D LDR 块解码（零新增依赖）。
//!
//! 按 Khronos ASTC 规范实现全 14 种块尺寸（4×4 至 12×12）与全部有效 2D 块模式：
//! 常量/void-extent 块、1–4 分区、单/双权重平面、BISE/Trit/Quint 整数序列、
//! 权重反采样（双线性插值）、端点位展开与蓝色反收缩/差分重建。
//! 颜色按 sRGB 编码值直接输出 RGBA8（不做线性化），保留模式与 HDR 端点输出洋红错误色。

const QUINTS_OF_INTEGER: [u8; 384] = [
    0, 0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0, 4, 0, 0, 0, 4, 0, 4, 4, 0, 4, 4, 4, 0, 1, 0, 1, 1, 0, 2, 1,
    0, 3, 1, 0, 4, 1, 0, 1, 4, 0, 4, 4, 1, 4, 4, 4, 0, 2, 0, 1, 2, 0, 2, 2, 0, 3, 2, 0, 4, 2, 0, 2,
    4, 0, 4, 4, 2, 4, 4, 4, 0, 3, 0, 1, 3, 0, 2, 3, 0, 3, 3, 0, 4, 3, 0, 3, 4, 0, 4, 4, 3, 4, 4, 4,
    0, 0, 1, 1, 0, 1, 2, 0, 1, 3, 0, 1, 4, 0, 1, 0, 4, 1, 4, 0, 4, 0, 4, 4, 0, 1, 1, 1, 1, 1, 2, 1,
    1, 3, 1, 1, 4, 1, 1, 1, 4, 1, 4, 1, 4, 1, 4, 4, 0, 2, 1, 1, 2, 1, 2, 2, 1, 3, 2, 1, 4, 2, 1, 2,
    4, 1, 4, 2, 4, 2, 4, 4, 0, 3, 1, 1, 3, 1, 2, 3, 1, 3, 3, 1, 4, 3, 1, 3, 4, 1, 4, 3, 4, 3, 4, 4,
    0, 0, 2, 1, 0, 2, 2, 0, 2, 3, 0, 2, 4, 0, 2, 0, 4, 2, 2, 0, 4, 3, 0, 4, 0, 1, 2, 1, 1, 2, 2, 1,
    2, 3, 1, 2, 4, 1, 2, 1, 4, 2, 2, 1, 4, 3, 1, 4, 0, 2, 2, 1, 2, 2, 2, 2, 2, 3, 2, 2, 4, 2, 2, 2,
    4, 2, 2, 2, 4, 3, 2, 4, 0, 3, 2, 1, 3, 2, 2, 3, 2, 3, 3, 2, 4, 3, 2, 3, 4, 2, 2, 3, 4, 3, 3, 4,
    0, 0, 3, 1, 0, 3, 2, 0, 3, 3, 0, 3, 4, 0, 3, 0, 4, 3, 0, 0, 4, 1, 0, 4, 0, 1, 3, 1, 1, 3, 2, 1,
    3, 3, 1, 3, 4, 1, 3, 1, 4, 3, 0, 1, 4, 1, 1, 4, 0, 2, 3, 1, 2, 3, 2, 2, 3, 3, 2, 3, 4, 2, 3, 2,
    4, 3, 0, 2, 4, 1, 2, 4, 0, 3, 3, 1, 3, 3, 2, 3, 3, 3, 3, 3, 4, 3, 3, 3, 4, 3, 0, 3, 4, 1, 3, 4,
];

const TRITS_OF_INTEGER: [u8; 1280] = [
    0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 0, 2, 1,
    0, 0, 0, 1, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 2, 0, 0, 0, 2, 2, 0, 0, 0, 2, 0, 2, 0, 0, 0, 2, 2, 0,
    0, 1, 2, 2, 0, 0, 2, 2, 2, 0, 0, 2, 0, 2, 0, 0, 0, 0, 1, 0, 0, 1, 0, 1, 0, 0, 2, 0, 1, 0, 0, 0,
    1, 2, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 2, 1, 1, 0, 0, 1, 1, 2, 0, 0, 0, 2, 1, 0, 0, 1, 2, 1,
    0, 0, 2, 2, 1, 0, 0, 2, 1, 2, 0, 0, 0, 0, 0, 2, 2, 1, 0, 0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 2, 2, 2,
    0, 0, 0, 1, 0, 1, 0, 0, 1, 0, 2, 0, 0, 1, 0, 0, 0, 2, 1, 0, 0, 1, 0, 1, 0, 1, 1, 0, 1, 0, 2, 1,
    0, 1, 0, 1, 0, 2, 1, 0, 0, 2, 0, 1, 0, 1, 2, 0, 1, 0, 2, 2, 0, 1, 0, 2, 0, 2, 1, 0, 0, 2, 2, 1,
    0, 1, 2, 2, 1, 0, 2, 2, 2, 1, 0, 2, 0, 2, 1, 0, 0, 0, 1, 1, 0, 1, 0, 1, 1, 0, 2, 0, 1, 1, 0, 0,
    1, 2, 1, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1, 0, 2, 1, 1, 1, 0, 1, 1, 2, 1, 0, 0, 2, 1, 1, 0, 1, 2, 1,
    1, 0, 2, 2, 1, 1, 0, 2, 1, 2, 1, 0, 0, 1, 0, 2, 2, 1, 1, 0, 2, 2, 2, 1, 0, 2, 2, 1, 0, 2, 2, 2,
    0, 0, 0, 2, 0, 1, 0, 0, 2, 0, 2, 0, 0, 2, 0, 0, 0, 2, 2, 0, 0, 1, 0, 2, 0, 1, 1, 0, 2, 0, 2, 1,
    0, 2, 0, 1, 0, 2, 2, 0, 0, 2, 0, 2, 0, 1, 2, 0, 2, 0, 2, 2, 0, 2, 0, 2, 0, 2, 2, 0, 0, 2, 2, 2,
    0, 1, 2, 2, 2, 0, 2, 2, 2, 2, 0, 2, 0, 2, 2, 0, 0, 0, 1, 2, 0, 1, 0, 1, 2, 0, 2, 0, 1, 2, 0, 0,
    1, 2, 2, 0, 0, 1, 1, 2, 0, 1, 1, 1, 2, 0, 2, 1, 1, 2, 0, 1, 1, 2, 2, 0, 0, 2, 1, 2, 0, 1, 2, 1,
    2, 0, 2, 2, 1, 2, 0, 2, 1, 2, 2, 0, 0, 2, 0, 2, 2, 1, 2, 0, 2, 2, 2, 2, 0, 2, 2, 2, 0, 2, 2, 2,
    0, 0, 0, 0, 2, 1, 0, 0, 0, 2, 2, 0, 0, 0, 2, 0, 0, 2, 0, 2, 0, 1, 0, 0, 2, 1, 1, 0, 0, 2, 2, 1,
    0, 0, 2, 1, 0, 2, 0, 2, 0, 2, 0, 0, 2, 1, 2, 0, 0, 2, 2, 2, 0, 0, 2, 2, 0, 2, 0, 2, 0, 2, 2, 0,
    2, 1, 2, 2, 0, 2, 2, 2, 2, 0, 2, 2, 0, 2, 0, 2, 0, 0, 1, 0, 2, 1, 0, 1, 0, 2, 2, 0, 1, 0, 2, 0,
    1, 2, 0, 2, 0, 1, 1, 0, 2, 1, 1, 1, 0, 2, 2, 1, 1, 0, 2, 1, 1, 2, 0, 2, 0, 2, 1, 0, 2, 1, 2, 1,
    0, 2, 2, 2, 1, 0, 2, 2, 1, 2, 0, 2, 0, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 0, 2, 2, 2,
    0, 0, 0, 0, 1, 1, 0, 0, 0, 1, 2, 0, 0, 0, 1, 0, 0, 2, 0, 1, 0, 1, 0, 0, 1, 1, 1, 0, 0, 1, 2, 1,
    0, 0, 1, 1, 0, 2, 0, 1, 0, 2, 0, 0, 1, 1, 2, 0, 0, 1, 2, 2, 0, 0, 1, 2, 0, 2, 0, 1, 0, 2, 2, 0,
    1, 1, 2, 2, 0, 1, 2, 2, 2, 0, 1, 2, 0, 2, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0, 1, 2, 0, 1, 0, 1, 0,
    1, 2, 0, 1, 0, 1, 1, 0, 1, 1, 1, 1, 0, 1, 2, 1, 1, 0, 1, 1, 1, 2, 0, 1, 0, 2, 1, 0, 1, 1, 2, 1,
    0, 1, 2, 2, 1, 0, 1, 2, 1, 2, 0, 1, 0, 0, 1, 2, 2, 1, 0, 1, 2, 2, 2, 0, 1, 2, 2, 0, 1, 2, 2, 2,
    0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 2, 0, 0, 1, 1, 0, 0, 2, 1, 1, 0, 1, 0, 1, 1, 1, 1, 0, 1, 1, 2, 1,
    0, 1, 1, 1, 0, 2, 1, 1, 0, 2, 0, 1, 1, 1, 2, 0, 1, 1, 2, 2, 0, 1, 1, 2, 0, 2, 1, 1, 0, 2, 2, 1,
    1, 1, 2, 2, 1, 1, 2, 2, 2, 1, 1, 2, 0, 2, 1, 1, 0, 0, 1, 1, 1, 1, 0, 1, 1, 1, 2, 0, 1, 1, 1, 0,
    1, 2, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 2, 1, 1, 0, 2, 1, 1, 1, 1, 2, 1,
    1, 1, 2, 2, 1, 1, 1, 2, 1, 2, 1, 1, 0, 1, 1, 2, 2, 1, 1, 1, 2, 2, 2, 1, 1, 2, 2, 1, 1, 2, 2, 2,
    0, 0, 0, 2, 1, 1, 0, 0, 2, 1, 2, 0, 0, 2, 1, 0, 0, 2, 2, 1, 0, 1, 0, 2, 1, 1, 1, 0, 2, 1, 2, 1,
    0, 2, 1, 1, 0, 2, 2, 1, 0, 2, 0, 2, 1, 1, 2, 0, 2, 1, 2, 2, 0, 2, 1, 2, 0, 2, 2, 1, 0, 2, 2, 2,
    1, 1, 2, 2, 2, 1, 2, 2, 2, 2, 1, 2, 0, 2, 2, 1, 0, 0, 1, 2, 1, 1, 0, 1, 2, 1, 2, 0, 1, 2, 1, 0,
    1, 2, 2, 1, 0, 1, 1, 2, 1, 1, 1, 1, 2, 1, 2, 1, 1, 2, 1, 1, 1, 2, 2, 1, 0, 2, 1, 2, 1, 1, 2, 1,
    2, 1, 2, 2, 1, 2, 1, 2, 1, 2, 2, 1, 0, 2, 1, 2, 2, 1, 2, 1, 2, 2, 2, 2, 1, 2, 2, 2, 1, 2, 2, 2,
    0, 0, 0, 1, 2, 1, 0, 0, 1, 2, 2, 0, 0, 1, 2, 0, 0, 2, 1, 2, 0, 1, 0, 1, 2, 1, 1, 0, 1, 2, 2, 1,
    0, 1, 2, 1, 0, 2, 1, 2, 0, 2, 0, 1, 2, 1, 2, 0, 1, 2, 2, 2, 0, 1, 2, 2, 0, 2, 1, 2, 0, 2, 2, 1,
    2, 1, 2, 2, 1, 2, 2, 2, 2, 1, 2, 2, 0, 2, 1, 2, 0, 0, 1, 1, 2, 1, 0, 1, 1, 2, 2, 0, 1, 1, 2, 0,
    1, 2, 1, 2, 0, 1, 1, 1, 2, 1, 1, 1, 1, 2, 2, 1, 1, 1, 2, 1, 1, 2, 1, 2, 0, 2, 1, 1, 2, 1, 2, 1,
    1, 2, 2, 2, 1, 1, 2, 2, 1, 2, 1, 2, 0, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2,
];

const BTQ_BITS: [u8; 21] = [
    1, 0, 2, 0, 1, 3, 1, 2, 4, 2, 3, 5, 3, 4, 6, 4, 5, 7, 5, 6, 8,
];

const BTQ_TRITS: [u8; 21] = [
    0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0,
];

const BTQ_QUINTS: [u8; 21] = [
    0, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0,
];

const ISE_SCALE: [u8; 21] = [
    1, 8, 2, 7, 13, 3, 10, 18, 4, 13, 23, 5, 16, 28, 6, 19, 33, 7, 22, 38, 8,
];

const ISE_DIVISOR: [u8; 21] = [
    0, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2, 0,
];

const WEIGHT_UNSCRAMBLE_UNQUANT: [u8; 384] = [
    0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 32, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 21, 43, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 16, 32, 48, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 64, 12, 52, 25, 39, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 9, 18, 27, 37, 46, 55, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 7, 57, 14, 50, 21, 43, 28, 36, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 17, 47, 5, 59, 23, 41, 11, 53, 28, 36, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 8, 12, 17, 21, 25, 29, 35, 39, 43, 47,
    52, 56, 60, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 16, 48, 3, 61, 19, 45,
    6, 58, 23, 41, 9, 55, 26, 38, 13, 51, 29, 35, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 8, 56,
    16, 48, 24, 40, 2, 62, 11, 53, 19, 45, 27, 37, 5, 59, 13, 51, 22, 42, 30, 34, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 34, 36, 38, 40, 42, 44, 46,
    48, 50, 52, 54, 56, 58, 60, 62, 64,
];

const COLOR_SCRAMBLED_OFFSETS: [u16; 17] = [
    0, 6, 14, 24, 36, 52, 72, 96, 128, 168, 216, 280, 360, 456, 584, 744, 936,
];

const COLOR_SCRAMBLED_TO_UQUANT: [u8; 1192] = [
    0, 255, 51, 204, 102, 153, 0, 36, 73, 109, 146, 182, 219, 255, 0, 255, 28, 227, 56, 199, 84,
    171, 113, 142, 0, 255, 69, 186, 23, 232, 92, 163, 46, 209, 116, 139, 0, 17, 34, 51, 68, 85,
    102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 0, 255, 67, 188, 13, 242, 80, 175, 27, 228,
    94, 161, 40, 215, 107, 148, 54, 201, 121, 134, 0, 255, 33, 222, 66, 189, 99, 156, 11, 244, 44,
    211, 77, 178, 110, 145, 22, 233, 55, 200, 88, 167, 121, 134, 0, 8, 16, 24, 33, 41, 49, 57, 66,
    74, 82, 90, 99, 107, 115, 123, 132, 140, 148, 156, 165, 173, 181, 189, 198, 206, 214, 222, 231,
    239, 247, 255, 0, 255, 32, 223, 65, 190, 97, 158, 6, 249, 39, 216, 71, 184, 104, 151, 13, 242,
    45, 210, 78, 177, 110, 145, 19, 236, 52, 203, 84, 171, 117, 138, 26, 229, 58, 197, 91, 164,
    123, 132, 0, 255, 16, 239, 32, 223, 48, 207, 65, 190, 81, 174, 97, 158, 113, 142, 5, 250, 21,
    234, 38, 217, 54, 201, 70, 185, 86, 169, 103, 152, 119, 136, 11, 244, 27, 228, 43, 212, 59,
    196, 76, 179, 92, 163, 108, 147, 124, 131, 0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52,
    56, 60, 65, 69, 73, 77, 81, 85, 89, 93, 97, 101, 105, 109, 113, 117, 121, 125, 130, 134, 138,
    142, 146, 150, 154, 158, 162, 166, 170, 174, 178, 182, 186, 190, 195, 199, 203, 207, 211, 215,
    219, 223, 227, 231, 235, 239, 243, 247, 251, 255, 0, 255, 16, 239, 32, 223, 48, 207, 64, 191,
    80, 175, 96, 159, 112, 143, 3, 252, 19, 236, 35, 220, 51, 204, 67, 188, 83, 172, 100, 155, 116,
    139, 6, 249, 22, 233, 38, 217, 54, 201, 71, 184, 87, 168, 103, 152, 119, 136, 9, 246, 25, 230,
    42, 213, 58, 197, 74, 181, 90, 165, 106, 149, 122, 133, 13, 242, 29, 226, 45, 210, 61, 194, 77,
    178, 93, 162, 109, 146, 125, 130, 0, 255, 8, 247, 16, 239, 24, 231, 32, 223, 40, 215, 48, 207,
    56, 199, 64, 191, 72, 183, 80, 175, 88, 167, 96, 159, 104, 151, 112, 143, 120, 135, 2, 253, 10,
    245, 18, 237, 26, 229, 35, 220, 43, 212, 51, 204, 59, 196, 67, 188, 75, 180, 83, 172, 91, 164,
    99, 156, 107, 148, 115, 140, 123, 132, 5, 250, 13, 242, 21, 234, 29, 226, 37, 218, 45, 210, 53,
    202, 61, 194, 70, 185, 78, 177, 86, 169, 94, 161, 102, 153, 110, 145, 118, 137, 126, 129, 0, 2,
    4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50,
    52, 54, 56, 58, 60, 62, 64, 66, 68, 70, 72, 74, 76, 78, 80, 82, 84, 86, 88, 90, 92, 94, 96, 98,
    100, 102, 104, 106, 108, 110, 112, 114, 116, 118, 120, 122, 124, 126, 129, 131, 133, 135, 137,
    139, 141, 143, 145, 147, 149, 151, 153, 155, 157, 159, 161, 163, 165, 167, 169, 171, 173, 175,
    177, 179, 181, 183, 185, 187, 189, 191, 193, 195, 197, 199, 201, 203, 205, 207, 209, 211, 213,
    215, 217, 219, 221, 223, 225, 227, 229, 231, 233, 235, 237, 239, 241, 243, 245, 247, 249, 251,
    253, 255, 0, 255, 8, 247, 16, 239, 24, 231, 32, 223, 40, 215, 48, 207, 56, 199, 64, 191, 72,
    183, 80, 175, 88, 167, 96, 159, 104, 151, 112, 143, 120, 135, 1, 254, 9, 246, 17, 238, 25, 230,
    33, 222, 41, 214, 49, 206, 57, 198, 65, 190, 73, 182, 81, 174, 89, 166, 97, 158, 105, 150, 113,
    142, 121, 134, 3, 252, 11, 244, 19, 236, 27, 228, 35, 220, 43, 212, 51, 204, 59, 196, 67, 188,
    75, 180, 83, 172, 91, 164, 99, 156, 107, 148, 115, 140, 123, 132, 4, 251, 12, 243, 20, 235, 28,
    227, 36, 219, 44, 211, 52, 203, 60, 195, 68, 187, 76, 179, 84, 171, 92, 163, 100, 155, 108,
    147, 116, 139, 124, 131, 6, 249, 14, 241, 22, 233, 30, 225, 38, 217, 46, 209, 54, 201, 62, 193,
    70, 185, 78, 177, 86, 169, 94, 161, 102, 153, 110, 145, 118, 137, 126, 129, 0, 255, 4, 251, 8,
    247, 12, 243, 16, 239, 20, 235, 24, 231, 28, 227, 32, 223, 36, 219, 40, 215, 44, 211, 48, 207,
    52, 203, 56, 199, 60, 195, 64, 191, 68, 187, 72, 183, 76, 179, 80, 175, 84, 171, 88, 167, 92,
    163, 96, 159, 100, 155, 104, 151, 108, 147, 112, 143, 116, 139, 120, 135, 124, 131, 1, 254, 5,
    250, 9, 246, 13, 242, 17, 238, 21, 234, 25, 230, 29, 226, 33, 222, 37, 218, 41, 214, 45, 210,
    49, 206, 53, 202, 57, 198, 61, 194, 65, 190, 69, 186, 73, 182, 77, 178, 81, 174, 85, 170, 89,
    166, 93, 162, 97, 158, 101, 154, 105, 150, 109, 146, 113, 142, 117, 138, 121, 134, 125, 130, 2,
    253, 6, 249, 10, 245, 14, 241, 18, 237, 22, 233, 26, 229, 30, 225, 34, 221, 38, 217, 42, 213,
    46, 209, 50, 205, 54, 201, 58, 197, 62, 193, 66, 189, 70, 185, 74, 181, 78, 177, 82, 173, 86,
    169, 90, 165, 94, 161, 98, 157, 102, 153, 106, 149, 110, 145, 114, 141, 118, 137, 122, 133,
    126, 129, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
    24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
    48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71,
    72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95,
    96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115,
    116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134,
    135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153,
    154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172,
    173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 191,
    192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210,
    211, 212, 213, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229,
    230, 231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 241, 242, 243, 244, 245, 246, 247, 248,
    249, 250, 251, 252, 253, 254, 255,
];

const QUANT_MODE_TABLE: [i8; 1280] = [
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 0, 0, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 1, 1, 1, 1, 0, 0, 0, 1, 2, 2, 3, 4, 5, 5, 6, 7, 8, 8, 9, 10, 11, 11,
    12, 13, 14, 14, 15, 16, 17, 17, 18, 19, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4,
    5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14, 15, 15, 16, 16, 17, 17,
    18, 18, 19, 19, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 1, 1, 1,
    2, 2, 2, 3, 3, 4, 4, 4, 5, 5, 5, 6, 6, 7, 7, 7, 8, 8, 8, 9, 9, 10, 10, 10, 11, 11, 11, 12, 12,
    13, 13, 13, 14, 14, 14, 15, 15, 16, 16, 16, 17, 17, 17, 18, 18, 19, 19, 19, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 1,
    1, 1, 1, 2, 2, 2, 2, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 7, 7, 7, 7, 8, 8, 8, 8, 9, 9, 10, 10,
    10, 10, 11, 11, 11, 11, 12, 12, 13, 13, 13, 13, 14, 14, 14, 14, 15, 15, 16, 16, 16, 16, 17, 17,
    17, 17, 18, 18, 19, 19, 19, 19, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1,
    1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8, 8, 9,
    9, 9, 9, 10, 10, 10, 10, 11, 11, 11, 11, 12, 12, 12, 12, 13, 13, 13, 13, 14, 14, 14, 14, 15,
    15, 15, 15, 16, 16, 16, 16, 17, 17, 17, 17, 18, 18, 18, 18, 19, 19, 19, 19, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1,
    2, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 4, 5, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 7, 8, 8, 8, 8,
    8, 9, 9, 9, 9, 10, 10, 10, 10, 10, 11, 11, 11, 11, 11, 12, 12, 12, 12, 13, 13, 13, 13, 13, 14,
    14, 14, 14, 14, 15, 15, 15, 15, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 19, 19,
    19, 19, 19, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2,
    3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 5, 5, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 7, 7, 8, 8, 8, 8, 8, 8,
    9, 9, 9, 9, 10, 10, 10, 10, 10, 10, 11, 11, 11, 11, 11, 11, 12, 12, 12, 12, 13, 13, 13, 13, 13,
    13, 14, 14, 14, 14, 14, 14, 15, 15, 15, 15, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 17, 18,
    18, 18, 18, 19, 19, 19, 19, 19, 19, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4,
    4, 4, 5, 5, 5, 5, 5, 5, 6, 6, 6, 6, 6, 7, 7, 7, 7, 7, 7, 7, 8, 8, 8, 8, 8, 8, 9, 9, 9, 9, 9,
    10, 10, 10, 10, 10, 10, 10, 11, 11, 11, 11, 11, 11, 12, 12, 12, 12, 12, 13, 13, 13, 13, 13, 13,
    13, 14, 14, 14, 14, 14, 14, 15, 15, 15, 15, 15, 16, 16, 16, 16, 16, 16, 16, 17, 17,
];

/// 从 16 字节小端位流的任意偏移读取最多 8 位。
fn read_bits(pcb: &[u8], bitcount: u32, bitoffset: u32) -> u32 {
    let byte = bitoffset / 8;
    let shift = bitoffset % 8;
    let lo = pcb.get(byte as usize).copied().unwrap_or(0) as u32;
    let hi = pcb.get(byte as usize + 1).copied().unwrap_or(0) as u32;
    ((lo | (hi << 8)) >> shift) & ((1 << bitcount) - 1)
}

/// 反转一个字节的位序（权重位流从块尾反向读取）。
fn bitrev8(mut p: u8) -> u8 {
    p = ((p & 0x0f) << 4) | ((p >> 4) & 0x0f);
    p = ((p & 0x33) << 2) | ((p >> 2) & 0x33);
    p = ((p & 0x55) << 1) | ((p >> 1) & 0x55);
    p
}

/// 计算 BISE 整数序列占用的比特数。
fn ise_bitcount(character_count: u32, quant_level: usize) -> u32 {
    if quant_level >= ISE_SCALE.len() {
        return 1024;
    }
    let divisor = (ISE_DIVISOR[quant_level] as u32 * 2) + 1;
    (ISE_SCALE[quant_level] as u32 * character_count).div_ceil(divisor)
}

/// 解码 BISE（bits + trits 或 bits + quints）整数序列。
fn decode_ise(
    data: &[u8],
    bit_offset: u32,
    character_count: usize,
    quant_level: usize,
) -> [u8; 64] {
    let mut out = [0u8; 64];
    let bits = BTQ_BITS[quant_level] as u32;
    let trits = BTQ_TRITS[quant_level] as usize;
    let quints = BTQ_QUINTS[quant_level] as usize;
    let mut results = [0u8; 68];
    let mut tq_blocks = [0u8; 22];
    let mut offset = bit_offset;

    for i in 0..character_count {
        results[i] = read_bits(data, bits, offset) as u8;
        offset += bits;
        if trits > 0 {
            const BITS_TO_READ: [u32; 5] = [2, 2, 1, 2, 1];
            const BLOCK_SHIFT: [u32; 5] = [0, 2, 4, 5, 7];
            const NEXT_LCOUNTER: [usize; 5] = [1, 2, 3, 4, 0];
            const HCOUNTER_INCR: [usize; 5] = [0, 0, 0, 0, 1];
            let lc = i % 5;
            let hc = (i / 5) % 22;
            let tdata = read_bits(data, BITS_TO_READ[lc], offset) as u8;
            offset += BITS_TO_READ[lc];
            tq_blocks[hc] |= tdata << BLOCK_SHIFT[lc];
            let _ = NEXT_LCOUNTER[lc];
            let _ = HCOUNTER_INCR[lc];
        }
        if quints > 0 {
            const BITS_TO_READ: [u32; 3] = [3, 2, 2];
            const BLOCK_SHIFT: [u32; 3] = [0, 3, 5];
            let lc = i % 3;
            let hc = (i / 3) % 22;
            let tdata = read_bits(data, BITS_TO_READ[lc], offset) as u8;
            offset += BITS_TO_READ[lc];
            tq_blocks[hc] |= tdata << BLOCK_SHIFT[lc];
        }
    }

    if trits > 0 {
        let blocks = character_count.div_ceil(5);
        for i in 0..blocks {
            let base = tq_blocks[i] as usize * 5;
            for j in 0..5 {
                results[5 * i + j] |= TRITS_OF_INTEGER[base + j] << bits;
            }
        }
    }
    if quints > 0 {
        let blocks = character_count.div_ceil(3);
        for i in 0..blocks {
            let base = tq_blocks[i] as usize * 3;
            for j in 0..3 {
                results[3 * i + j] |= QUINTS_OF_INTEGER[base + j] << bits;
            }
        }
    }
    out[..character_count].copy_from_slice(&results[..character_count]);
    out
}

/// 11 位块模式解析后的权重网格与量化参数。
#[derive(Clone, Copy)]
struct BlockMode {
    weights_x: u32,
    weights_y: u32,
    is_dual_plane: bool,
    quant_mode: usize,
}

/// 解析 2D 的 11 位块模式，与 ASTC 规范附录 C.2.4 一致。
fn decode_block_mode_2d(block_mode: u32) -> Option<BlockMode> {
    let mut base_quant_mode = (block_mode >> 4) & 1;
    let mut h = (block_mode >> 9) & 1;
    let mut d = (block_mode >> 10) & 1;
    let a = (block_mode >> 5) & 0x3;
    let (weights_x, weights_y);

    if (block_mode & 3) != 0 {
        base_quant_mode |= (block_mode & 3) << 1;
        let b = (block_mode >> 7) & 3;
        match (block_mode >> 2) & 3 {
            0 => {
                weights_x = b + 4;
                weights_y = a + 2;
            }
            1 => {
                weights_x = b + 8;
                weights_y = a + 2;
            }
            2 => {
                weights_x = a + 2;
                weights_y = b + 8;
            }
            _ => {
                let b = b & 1;
                if block_mode & 0x100 != 0 {
                    weights_x = b + 2;
                    weights_y = a + 2;
                } else {
                    weights_x = a + 2;
                    weights_y = b + 6;
                }
            }
        }
    } else {
        base_quant_mode |= ((block_mode >> 2) & 3) << 1;
        if (block_mode >> 2) & 3 == 0 {
            return None;
        }
        let b = (block_mode >> 9) & 3;
        match (block_mode >> 7) & 3 {
            0 => {
                weights_x = 12;
                weights_y = a + 2;
            }
            1 => {
                weights_x = a + 2;
                weights_y = 12;
            }
            2 => {
                weights_x = a + 6;
                weights_y = b + 6;
                d = 0;
                h = 0;
            }
            _ => match (block_mode >> 5) & 3 {
                0 => {
                    weights_x = 6;
                    weights_y = 10;
                }
                1 => {
                    weights_x = 10;
                    weights_y = 6;
                }
                _ => return None,
            },
        }
    }

    let weight_count = weights_x * weights_y * (d + 1);
    let quant_mode = (base_quant_mode as i32 - 2 + 6 * h as i32) as usize;
    let weight_bits = ise_bitcount(weight_count, quant_mode);
    // 权重位数须落在 24..=96，且端点位数预算必须严格大于权重位数。
    let endpoint_budget = if d != 0 { 109 } else { 111 };
    if weight_count > 64
        || !(24..=96).contains(&weight_bits)
        || endpoint_budget <= weight_bits as i32
    {
        return None;
    }
    Some(BlockMode {
        weights_x,
        weights_y,
        is_dual_plane: d != 0,
        quant_mode,
    })
}

/// ASTC 分区哈希函数（hash52）。
fn hash52(mut inp: u32) -> u32 {
    inp ^= inp >> 15;
    inp = inp.wrapping_mul(0xEEDE_0891);
    inp ^= inp >> 5;
    inp = inp.wrapping_add(inp << 16);
    inp ^= inp >> 7;
    inp ^= inp >> 3;
    inp ^= inp << 6;
    inp ^= inp >> 17;
    inp
}

/// 计算纹素 (x, y) 所属的分区（小尺寸块坐标加倍以获得更好分布）。
fn select_partition(seed: u32, x: u32, y: u32, partition_count: u32, small_block: bool) -> u32 {
    let (x, y) = if small_block {
        (x << 1, y << 1)
    } else {
        (x, y)
    };
    let seed = seed + (partition_count - 1) * 1024;
    let rnum = hash52(seed);
    let mut s = [0u32; 12];
    for (i, item) in s.iter_mut().enumerate() {
        let shift = match i {
            8..=11 => [18, 22, 26, 30][i - 8],
            _ => (i as u32) * 4,
        };
        let mut v = if i == 11 {
            ((rnum >> 30) | (rnum << 2)) & 0xF
        } else {
            (rnum >> shift) & 0xF
        };
        v *= v;
        *item = v;
    }
    let (sh1, sh2) = if seed & 1 != 0 {
        (
            if seed & 2 != 0 { 4 } else { 5 },
            if partition_count == 3 { 6 } else { 5 },
        )
    } else {
        (
            if partition_count == 3 { 6 } else { 5 },
            if seed & 2 != 0 { 4 } else { 5 },
        )
    };
    let sh3 = if seed & 0x10 != 0 { sh1 } else { sh2 };
    for i in 0..8 {
        s[i] >>= if i % 2 == 0 { sh1 } else { sh2 };
    }
    for i in 8..12 {
        s[i] >>= sh3;
    }
    let a = (s[0] * x + s[1] * y + (rnum >> 14)) & 0x3f;
    let b = (s[2] * x + s[3] * y + (rnum >> 10)) & 0x3f;
    let c = (s[4] * x + s[5] * y + (rnum >> 6)) & 0x3f;
    let d = (s[6] * x + s[7] * y + (rnum >> 2)) & 0x3f;
    let b = if partition_count <= 1 { 0 } else { b };
    let c = if partition_count <= 2 { 0 } else { c };
    let d = if partition_count <= 3 { 0 } else { d };
    if a >= b && a >= c && a >= d {
        0
    } else if b >= c && b >= d {
        1
    } else if c >= d {
        2
    } else {
        3
    }
}

/// 纹素到权重网格的截尾双线性插值（对应规范中的 weight infill）。
fn decimate_weights(
    texels_x: u32,
    texels_y: u32,
    weights_x: u32,
    weights_y: u32,
    weights: &[u8],
    out: &mut [u8],
    out_offset: usize,
) {
    let count = (texels_x * texels_y) as usize;
    if weights_x == texels_x && weights_y == texels_y {
        out[out_offset..out_offset + count].copy_from_slice(&weights[..count]);
        return;
    }
    for y in 0..texels_y {
        for x in 0..texels_x {
            let xw = (((1024 + texels_x / 2) / (texels_x - 1)) * x * (weights_x - 1) + 32) >> 6;
            let yw = (((1024 + texels_y / 2) / (texels_y - 1)) * y * (weights_y - 1) + 32) >> 6;
            let xf = xw & 0xF;
            let yf = yw & 0xF;
            let xi = xw >> 4;
            let yi = yw >> 4;
            let q0 = (xi + yi * weights_x) as usize;
            let q1 = q0 + 1;
            let q2 = q0 + weights_x as usize;
            let q3 = q2 + 1;
            let prod = xf * yf;
            let w3 = (prod + 8) >> 4;
            let w1 = xf - w3;
            let w2 = yf - w3;
            let w0 = 16 + w3 - xf - yf;
            let mut sum = 0u32;
            for (q, w) in [(q0, w0), (q1, w1), (q2, w2), (q3, w3)] {
                if w != 0 {
                    sum += weights.get(q).copied().unwrap_or(0) as u32 * w;
                }
            }
            out[out_offset + (y * texels_x + x) as usize] = ((sum + 8) >> 4) as u8;
        }
    }
}

/// 蓝色反收缩：R/G 通道向 B 通道折半。
fn uncontract(c: [i32; 4]) -> [i32; 4] {
    let b = c[2];
    [(c[0] + b) >> 1, (c[1] + b) >> 1, c[2], c[3]]
}

/// 差分端点的 bit transfer（编码/解码互为逆运算）。
fn bit_transfer_signed(a: &mut [i32; 4], b: &mut [i32; 4]) {
    for i in 0..4 {
        let (ai, bi) = (a[i], b[i]);
        b[i] = ((bi as u32) >> 1) as i32 | (ai & 0x80);
        a[i] = (ai << 25) >> 26;
    }
}

/// 按颜色格式与量化整数解包一对 8-bit 端点（sRGB LDR）。
fn unpack_color_endpoints(format: u32, values: &[u8]) -> ([u8; 4], [u8; 4]) {
    let v = |i: usize| values[i] as i32;
    let (e0, e1) = match format {
        0 => ([v(0), v(0), v(0), 255], [v(1), v(1), v(1), 255]),
        1 => {
            let l0 = (v(0) >> 2) | (v(1) & 0xc0);
            let l1 = (l0 + (v(1) & 0x3f)).min(255);
            ([l0, l0, l0, 255], [l1, l1, l1, 255])
        }
        4 => ([v(0), v(0), v(0), v(2)], [v(1), v(1), v(1), v(3)]),
        5 => {
            let mut lum0 = v(0) | ((v(1) & 0x80) << 1);
            let mut lum1 = v(1) & 0x7f;
            let mut a0 = v(2) | ((v(3) & 0x80) << 1);
            let mut a1 = v(3) & 0x7f;
            if lum1 & 0x40 != 0 {
                lum1 -= 0x80;
            }
            if a1 & 0x40 != 0 {
                a1 -= 0x80;
            }
            lum0 >>= 1;
            lum1 >>= 1;
            a0 >>= 1;
            a1 >>= 1;
            lum1 = (lum1 + lum0).clamp(0, 255);
            a1 = (a1 + a0).clamp(0, 255);
            ([lum0, lum0, lum0, a0], [lum1, lum1, lum1, a1])
        }
        6 => (
            [
                (v(0) * v(3)) >> 8,
                (v(1) * v(3)) >> 8,
                (v(2) * v(3)) >> 8,
                255,
            ],
            [v(0), v(1), v(2), 255],
        ),
        10 => (
            [
                (v(0) * v(3)) >> 8,
                (v(1) * v(3)) >> 8,
                (v(2) * v(3)) >> 8,
                v(4),
            ],
            [v(0), v(1), v(2), v(5)],
        ),
        8 | 9 | 12 | 13 => {
            let direct = format == 8 || format == 12;
            let alpha = format >= 12;
            let mut c0 = [v(0), v(2), v(4), if alpha { v(6) } else { 255 }];
            let mut c1 = [v(1), v(3), v(5), if alpha { v(7) } else { 255 }];
            if direct {
                if c0[0] + c0[1] + c0[2] > c1[0] + c1[1] + c1[2] {
                    c0 = uncontract(c0);
                    c1 = uncontract(c1);
                    std::mem::swap(&mut c0, &mut c1);
                }
            } else {
                bit_transfer_signed(&mut c1, &mut c0);
                let rgb_sum = c1[0] + c1[1] + c1[2];
                for i in 0..4 {
                    c1[i] += c0[i];
                }
                if rgb_sum < 0 {
                    c0 = uncontract(c0);
                    c1 = uncontract(c1);
                    std::mem::swap(&mut c0, &mut c1);
                }
                for i in 0..4 {
                    c0[i] = c0[i].clamp(0, 255);
                    c1[i] = c1[i].clamp(0, 255);
                }
                if !alpha {
                    c0[3] = 255;
                    c1[3] = 255;
                }
            }
            (c0, c1)
        }
        // HDR 端点在 LDR_SRGB 配置下仅该分区输出洋红错误色，其余分区照常解码。
        _ => return (ERROR_COLOR, ERROR_COLOR),
    };
    let convert = |c: [i32; 4]| {
        [
            c[0].clamp(0, 255) as u8,
            c[1].clamp(0, 255) as u8,
            c[2].clamp(0, 255) as u8,
            c[3].clamp(0, 255) as u8,
        ]
    };
    (convert(e0), convert(e1))
}

/// 洋红错误色。
const ERROR_COLOR: [u8; 4] = [255, 0, 255, 255];

/// 解码单个 ASTC 2D 块到行优先 RGBA8 缓冲（长度 `block_x * block_y * 4`）。
pub(super) fn decode_astc_block(block: &[u8], out: &mut [u8], block_x: u32, block_y: u32) {
    let texels = (block_x * block_y) as usize;
    debug_assert_eq!(out.len(), texels * 4);
    let pcb = &block[..16];
    let block_mode = read_bits(pcb, 11, 0);

    // 常量色与 void-extent 块。
    if block_mode & 0x1ff == 0x1fc {
        let is_const_f16 = block_mode & 0x200 != 0;
        let mut valid = !is_const_f16;
        if valid {
            // 2D void-extent 的保留位必须为 3，且 S/T 区间非空（或全 1 表示无约束）。
            let rsvbits = read_bits(pcb, 2, 10);
            let vx_low_s = read_bits(pcb, 8, 12) | (read_bits(pcb, 5, 20) << 8);
            let vx_high_s = read_bits(pcb, 13, 25);
            let vx_low_t = read_bits(pcb, 8, 38) | (read_bits(pcb, 5, 46) << 8);
            let vx_high_t = read_bits(pcb, 13, 51);
            let all_ones = vx_low_s == 0x1fff
                && vx_high_s == 0x1fff
                && vx_low_t == 0x1fff
                && vx_high_t == 0x1fff;
            valid = rsvbits == 3 && (all_ones || (vx_low_s < vx_high_s && vx_low_t < vx_high_t));
        }
        let color = if valid {
            let mut c = [0u8; 4];
            for i in 0..4 {
                let u = (pcb[2 * i + 8] as u16) | ((pcb[2 * i + 9] as u16) << 8);
                c[i] = (u >> 8) as u8;
            }
            c
        } else {
            ERROR_COLOR
        };
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&color);
        }
        return;
    }

    let Some(mode) = decode_block_mode_2d(block_mode)
        .filter(|m| m.weights_x <= block_x && m.weights_y <= block_y)
    else {
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&ERROR_COLOR);
        }
        return;
    };
    let partition_count = read_bits(pcb, 2, 11) + 1;
    let weight_count = mode.weights_x * mode.weights_y;
    let real_weight_count = if mode.is_dual_plane {
        weight_count * 2
    } else {
        weight_count
    };
    let bits_for_weights = ise_bitcount(real_weight_count, mode.quant_mode);
    let mut bswapped = [0u8; 16];
    for i in 0..16 {
        bswapped[i] = bitrev8(pcb[15 - i]);
    }
    let weight_indices = decode_ise(&bswapped, 0, real_weight_count as usize, mode.quant_mode);
    let qat = &WEIGHT_UNSCRAMBLE_UNQUANT[mode.quant_mode * 32..(mode.quant_mode + 1) * 32];
    let mut weights = [0u8; 64];
    let mut weights_p2 = [0u8; 64];
    if mode.is_dual_plane {
        for i in 0..weight_count as usize {
            weights[i] = qat[weight_indices[2 * i] as usize];
            weights_p2[i] = qat[weight_indices[2 * i + 1] as usize];
        }
    } else {
        for i in 0..weight_count as usize {
            weights[i] = qat[weight_indices[i] as usize];
        }
    }
    let mut invalid = mode.is_dual_plane && partition_count == 4;

    // 颜色端点格式与分区种子。
    let mut color_formats = [0u32; 4];
    let mut highpart_size = 0u32;
    let mut partition_index = 0u32;
    if partition_count == 1 {
        color_formats[0] = read_bits(pcb, 4, 13);
    } else {
        highpart_size = 3 * partition_count - 4;
        let below_weights_pos = 128 - bits_for_weights - highpart_size;
        let encoded_type =
            read_bits(pcb, 6, 23) | (read_bits(pcb, highpart_size, below_weights_pos) << 6);
        partition_index = read_bits(pcb, 10, 13);
        if encoded_type & 3 == 0 {
            for f in &mut color_formats[..partition_count as usize] {
                *f = (encoded_type >> 2) & 0xf;
            }
            highpart_size = 0;
        } else {
            let baseclass = (encoded_type & 3) - 1;
            let mut bitpos = 2;
            for i in 0..partition_count as usize {
                color_formats[i] = (((encoded_type >> bitpos) & 1) + baseclass) << 2;
                bitpos += 1;
            }
            for i in 0..partition_count as usize {
                color_formats[i] |= (encoded_type >> bitpos) & 3;
                bitpos += 2;
            }
        }
    }

    let mut color_integer_count = 0usize;
    for i in 0..partition_count as usize {
        color_integer_count += 2 * ((color_formats[i] >> 2) as usize + 1);
    }
    invalid |= color_integer_count > 18;

    let color_bits = ((if partition_count == 1 { 111i32 } else { 99i32 })
        - bits_for_weights as i32
        - highpart_size as i32
        - if mode.is_dual_plane { 2 } else { 0 })
    .max(0);
    let quant_level =
        QUANT_MODE_TABLE[(color_integer_count / 2).min(9) * 128 + (color_bits as usize).min(127)];
    invalid |= quant_level < 4;

    let mut plane2_component = 0usize;
    if invalid {
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&ERROR_COLOR);
        }
        return;
    }

    let color_offset = if partition_count == 1 { 17 } else { 29 };
    let raw_colors = decode_ise(pcb, color_offset, color_integer_count, quant_level as usize);
    let color_base = COLOR_SCRAMBLED_OFFSETS[(quant_level - 4) as usize] as usize;
    let color_table = &COLOR_SCRAMBLED_TO_UQUANT[color_base..];
    let mut color_values = [[0u8; 8]; 4];
    let mut cursor = 0usize;
    for i in 0..partition_count as usize {
        let vals = 2 * ((color_formats[i] >> 2) as usize + 1);
        for j in 0..vals {
            color_values[i][j] = color_table[raw_colors[cursor + j] as usize];
        }
        cursor += vals;
    }
    if mode.is_dual_plane {
        let below_weights_pos = 128 - bits_for_weights - highpart_size;
        plane2_component = read_bits(pcb, 2, below_weights_pos - 2) as usize;
    }

    let mut endpoints = [([0u8; 4], [0u8; 4]); 4];
    for i in 0..partition_count as usize {
        endpoints[i] = unpack_color_endpoints(color_formats[i], &color_values[i]);
    }
    if invalid {
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&ERROR_COLOR);
        }
        return;
    }

    // 权重反采样到每个纹素的两个平面。
    let mut texel_weights = [vec![0u8; texels], vec![0u8; texels]];
    decimate_weights(
        block_x,
        block_y,
        mode.weights_x,
        mode.weights_y,
        &weights[..weight_count as usize],
        &mut texel_weights[0],
        0,
    );
    if mode.is_dual_plane {
        decimate_weights(
            block_x,
            block_y,
            mode.weights_x,
            mode.weights_y,
            &weights_p2[..weight_count as usize],
            &mut texel_weights[1],
            0,
        );
    } else {
        let (plane1, plane2) = texel_weights.split_at_mut(1);
        plane2[0].copy_from_slice(&plane1[0]);
    }

    // 分区表按纹素序号（行优先）计算。
    let small_block = texels < 32;

    for y in 0..block_y {
        for x in 0..block_x {
            let tix = (y * block_x + x) as usize;
            let p = select_partition(partition_index, x, y, partition_count, small_block) as usize;
            let (e0, e1) = endpoints[p];
            let dst = &mut out[tix * 4..tix * 4 + 4];
            for c in 0..4 {
                // 在 sRGB 8-bit 端点左移 8 位并置 0x80 的 16-bit 空间插值，再取高字节。
                let a = (e0[c] as i32) << 8 | 0x80;
                let b = (e1[c] as i32) << 8 | 0x80;
                let plane = usize::from(mode.is_dual_plane && c == plane2_component);
                let w = texel_weights[plane][tix] as i32;
                let v = a + (((b - a) * w + 32) >> 6);
                dst[c] = (v >> 8).clamp(0, 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 常量色块（void-extent U16）按高字节展开到全块。
    #[test]
    fn astc_constant_color_block() {
        // 低 11 位 0x1FC + bit10 保留 3 + bit9=0（UNORM16），颜色 4 个 u16。
        let mut block = [0u8; 16];
        block[0] = 0xfc;
        block[1] = 0x0d; // bit9=0 (UNORM16)，bit10..11=3（2D void-extent 保留位）
        block[3] = 0x02; // vx_high_s = 1 > vx_low_s = 0
        block[6] = 0x08; // vx_high_t = 1 > vx_low_t = 0
        block[8..16].copy_from_slice(&[0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a, 0xef, 0xcd]);
        let mut out = [0u8; 64];
        decode_astc_block(&block, &mut out, 4, 4);
        assert_eq!(&out[0..4], &[0x12, 0x56, 0x9a, 0xcd]);
        assert!(out.chunks_exact(4).all(|px| px == &out[0..4]));
    }

    /// 保留块模式与常量色 F16（LDR）均输出洋红错误色。
    #[test]
    fn astc_reserved_and_f16_constant_produce_error_color() {
        let mut out = [0u8; 64];
        decode_astc_block(&[0xff; 16], &mut out, 4, 4);
        assert!(out.chunks_exact(4).all(|px| px == &ERROR_COLOR));
        let mut f16_const = [0u8; 16];
        f16_const[0] = 0xfc;
        f16_const[1] = 0x0f; // bit9=1 (FLOAT16)
        decode_astc_block(&f16_const, &mut out, 4, 4);
        assert!(out.chunks_exact(4).all(|px| px == &ERROR_COLOR));
    }

    /// 14 种块尺寸的官方参考编码块：首/末像素与全缓冲 FNV-1a 校验和逐字节一致。
    #[test]
    fn astc_all_14_block_sizes_match_arm_reference() {
        let vectors: [(u32, u32, &str, [u8; 4], [u8; 4], u64); 14] = [
            (
                4,
                4,
                "528481a3317748ebeeb91293c1ef553e",
                [204, 170, 153, 51],
                [153, 68, 149, 85],
                0x2e3770d9151712f3,
            ),
            (
                5,
                4,
                "c284b958bf5317e334afa34a10ffa9d7",
                [232, 171, 163, 69],
                [163, 232, 163, 100],
                0x9f5a1b1cf6dd7491,
            ),
            (
                5,
                5,
                "f184393f8e953f878bea19902f446368",
                [232, 186, 174, 69],
                [232, 186, 255, 69],
                0xdf92e10bfe2343f2,
            ),
            (
                6,
                5,
                "5129c947cb5d9751b55d254833034065",
                [232, 232, 209, 23],
                [23, 116, 92, 209],
                0x5e824c744b64b4b8,
            ),
            (
                6,
                6,
                "7d84648a8d061059ba3471c4dd249a5c",
                [219, 219, 219, 73],
                [146, 146, 146, 110],
                0xbda5dc33bf7fff4d,
            ),
            (
                8,
                5,
                "6590bac1edaa95ed5a36adc1a0fb75ec",
                [219, 182, 182, 73],
                [109, 182, 146, 109],
                0x6bac632e700b9b6d,
            ),
            (
                8,
                6,
                "7de8c8b553af79ee27096b6d70f7a36a",
                [227, 142, 171, 56],
                [114, 128, 157, 99],
                0x3c5ca239c6d7f0fe,
            ),
            (
                8,
                8,
                "448d2465ddeab18370a04480a89366cc",
                [182, 182, 182, 109],
                [103, 124, 62, 182],
                0x00b44c647b9744b7,
            ),
            (
                10,
                5,
                "65c94098a4c24aa6d989b4b0d29304cc",
                [219, 219, 182, 73],
                [73, 146, 146, 109],
                0xf8c75644eb1e475f,
            ),
            (
                10,
                6,
                "65e924b85bd54a9ec9cd9916c1e246cc",
                [219, 219, 146, 109],
                [219, 219, 146, 109],
                0xd997dca6fa67b2e5,
            ),
            (
                10,
                8,
                "54837db32bfe13f67fea93717dda2c7d",
                [204, 153, 102, 102],
                [0, 102, 153, 204],
                0xade9fafe57fe0c57,
            ),
            (
                10,
                10,
                "65c96b5825b98aa8c64acad27aec0d9c",
                [182, 146, 109, 73],
                [127, 145, 109, 182],
                0xfc44bb58f36b0668,
            ),
            (
                12,
                10,
                "4468d1271c395254bd0d2e3ddedfbfdc",
                [146, 182, 109, 109],
                [73, 73, 219, 109],
                0x109bac3d0b2c4b01,
            ),
            (
                12,
                12,
                "a481cd39b7ebd897dbaf8150aeea7cd8",
                [181, 165, 103, 119],
                [181, 165, 103, 119],
                0x8e265dd0fd778282,
            ),
        ];
        for (bx, by, hex, first, last, checksum) in vectors {
            let mut block = [0u8; 16];
            for (i, byte) in block.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
            }
            let mut out = vec![0u8; bx as usize * by as usize * 4];
            decode_astc_block(&block, &mut out, bx, by);
            assert_eq!(&out[0..4], &first, "块 {bx}×{by} 首像素");
            assert_eq!(&out[out.len() - 4..], &last, "块 {bx}×{by} 末像素");
            let mut hash = 0xcbf29ce4_8422_2325u64;
            for byte in &out {
                hash = (hash ^ *byte as u64).wrapping_mul(0x100_0000_01b3);
            }
            assert_eq!(hash, checksum, "块 {bx}×{by} 全缓冲校验");
        }
    }
}
