//! 18 点的菜单栏头像。沿用骑手的蓝帽、橙喙和红围巾，在 2 倍像素网格上单独画，
//! 让角标和眼神在系统缩小图标后仍能辨认。只传入状态和数量，不读取任务内容。

use tauri::image::Image;

const SIZE: usize = 36;
const INK: u32 = 0x162c40;
const SKY: u32 = 0x77d6ff;
const MINT: u32 = 0x67f2ba;
const GOLD: u32 = 0xffc243;
const RED: u32 = 0xe53045;

// 眼睛、配饰独立叠加。底部留出点头时的位移。
const BIRD: &str = "\
......########
....############
...###bbbbbbbb###
..##bbbwwwwbbbbb##
.##bbwwbbbbbbbbbb##
.##bbbbbbbbbbbbbbb##
##dbbbbbdddddddddd####
##dbbdddddbbbbbbbbbbb##
##ddd##################
.#######cccccccc######
..###ccccccccccccc##
..##cccccccccccccc##
.##sccccccccccccccc##
.##sccccccccccccccc##
.##scccccccccccccc########
.##sccccccccccccc#############
.##scccccccccccc##yyyyyyyyyy#####
.##scccccccccccc##ygggggggggyyy###
..##sccccccccccc##yyyyyyyyyyyyyyy##
..##scccccppppcc##yyyyyyyyyyyyyyy###
..##sscccpppppcc################yy##
...##sscccccccccc#ooooooooooooo#y###
..###sscccccccccc##oooooooooooo###
.######sccccccccc##oooooooooooo##
##rrrr###cccccccc##ooooooooooo##
##rrrrrr###########roooooooooo##
.##rrrtttttttttrr##rroooooooo##
..###rrrrrrrrrrrr###rrroooo###
.##rrr####rrrrrr##.##########
########ss########..#######
..#####ssccccc##
.....##scccccc##
.....###########
......#########";

const PHONE: &str = "\
..#######
.##mmmmm##
##mmmmmmm#
##mmmmm###
##mmm####
##mmm##
##mmm##
.##mmm##.####
.##mmm####mm##
..##mmmmmmmmm##
...##mmmmmmmmm#
....###mmmmmm##
......########";

const HEADSET: &str = "\
..######
.##dddd##
##ddmmdd##
##dmmmmd##
##dmmmmd##
##ddmmdd##
.##dddd##
..######...####
.....##########
.......########";

const GLASSES: &str = "\
.......##########
......###########
...#####bbbbbbb##
######bbwwbbbbbb#
###..#bwbbbbbbbb#
.....#bbbbbbbbbb#
.....#bbbbbbbbbb#
.....#bbbbbbbbbb#
.....##bbbbbbbb##
......##########";

const LETTER: &str = "\
###########
###########
##ddwwwdd##
##wwdddww##
##wwwdwww##
##wwwwwww##
###########
###########";

// 进度环内只有约 26 像素。单画小头像，保留眼神、帽檐、喙、红围巾和方向箭头。
const COURIER: &str = "\
......#######
....##bbwwbbb##
...#bbwwbbbbbbb#
..#bbbbbbbbbbbb#
..#dddd#########
..######cccccc##
..#scccccccccc#
..#sccc###ccccc#
.#sccc#####cccc#
.#sccc###w#ccccc#
.#sccc#####c#########
.#scccc###c##ggggggyy##
.#sscpppccc#yyyyyyyyyyy#
..#sspppccc############y#
..##ssccccc#oooooooooo##
.#####sccccc#oooooooo##
.##rrr########oooooo##
..#rrrrrrrrr#########
...##rrrrtttrr##
....###########
.....##sscccc#
......##scccc#
.......######";

struct Pixels(Vec<u8>);

impl Pixels {
    fn put(&mut self, x: usize, y: usize, rgb: u32) {
        let i = (y * SIZE + x) * 4;
        debug_assert!(x < SIZE && y < SIZE);
        self.0[i..i + 4].copy_from_slice(&((rgb << 8) | 255).to_be_bytes());
    }

    fn stamp(&mut self, x: usize, y: usize, sprite: &str) {
        for (dy, line) in sprite.lines().enumerate() {
            for (dx, dot) in line.bytes().enumerate() {
                let color = match dot {
                    b'.' => continue,
                    b'#' => INK,
                    b'w' => 0xffffff,
                    b'c' => 0xfff3d5,
                    b's' => 0xd9c4a2,
                    b'p' => 0xff9570,
                    b'r' => 0xd84b39,
                    b't' => 0xff8960,
                    b'y' => 0xffca53,
                    b'g' => 0xffef99,
                    b'o' => 0xf4873d,
                    b'b' => 0x58baff,
                    b'd' => 0x2475be,
                    b'm' => MINT,
                    _ => unreachable!(),
                };
                self.put(x + dx, y + dy, color);
            }
        }
    }

    // 每行 5 位，每块为 2 × 2 像素。「9+」额外向左拓宽两列。
    fn badge(&mut self, bg: u32, glyph: [u8; 5]) {
        let cols = if glyph.iter().any(|&row| row > 31) {
            7
        } else {
            5
        };
        let width = 6 + 2 * cols;
        for y in 0..16 {
            for x in 0..width {
                let corner = x.min(width - 1 - x) + y.min(15 - y);
                if corner >= 3 {
                    let border = corner < 5 || x == 0 || x == width - 1 || y == 0 || y == 15;
                    self.put(SIZE - width + x, y, if border { INK } else { bg });
                }
            }
        }
        let fg = if bg == RED { 0xffffff } else { INK };
        for (dy, row) in glyph.into_iter().enumerate() {
            for dx in 0..cols {
                if row & (1 << (cols - dx - 1)) != 0 {
                    let (x, y) = (SIZE - width + 3 + dx * 2, 3 + dy * 2);
                    self.put(x, y, fg);
                    self.put(x + 1, y, fg);
                    self.put(x, y + 1, fg);
                    self.put(x + 1, y + 1, fg);
                }
            }
        }
    }
}

/// 从正上方顺时针绘制。总大小未知时仅转动四段短弧，不猜测百分比。
pub fn transfer(upload: bool, percent: Option<u8>, frame: u8) -> Image<'static> {
    let mut pixels = Pixels(vec![0; SIZE * SIZE * 4]);
    let step = usize::from(frame % 4);
    pixels.stamp(6, 7 + [0, 0, 1, 1][step], COURIER);
    let arrow = if upload {
        "...###...\n..##b##..\n.##bbb##.\n##bbbbb##\n#bbbbbbb#\n###bbb###\n..#bbb#..\n..#bbb#..\n..#####.."
    } else {
        "..#####..\n..#mmm#..\n..#mmm#..\n###mmm###\n#mmmmmmm#\n##mmmmm##\n.##mmm##.\n..##m##..\n...###..."
    };
    pixels.stamp(18, 8 + [0, 1, 1, 0][step], arrow);
    let color = if upload { SKY } else { MINT };
    for y in 0..SIZE {
        for x in 0..SIZE {
            // 二倍坐标使偶数宽度的头像与进度环同心。
            let dx = (2 * x + 1) as i32 - SIZE as i32;
            let dy = (2 * y + 1) as i32 - SIZE as i32;
            let radius = dx * dx + dy * dy;
            if radius < 26 * 26 {
                continue;
            }
            if radius >= 36 * 36 {
                let i = (y * SIZE + x) * 4;
                pixels.0[i..i + 4].fill(0);
                continue;
            }
            let turn = ((dx as f32).atan2(-dy as f32) / std::f32::consts::TAU).rem_euclid(1.);
            let filled = match percent {
                Some(p) => turn * 100. < p as f32,
                None => (turn * 4. - step as f32 * 0.25).rem_euclid(1.) < 0.42,
            };
            let rgb = if !(28 * 28..34 * 34).contains(&radius) {
                INK
            } else if filled {
                color
            } else {
                0x3c5269
            };
            pixels.put(x, y, rgb);
        }
    }
    Image::new_owned(pixels.0, SIZE as u32, SIZE as u32)
}

// 3 × 5 数字居中。两位数及以上显示「9+」，确切数量交给菜单文字。
const COUNTS: [[u8; 5]; 11] = [
    [14, 10, 10, 10, 14],
    [4, 12, 4, 4, 14],
    [14, 2, 14, 8, 14],
    [14, 2, 14, 2, 14],
    [10, 10, 14, 2, 2],
    [14, 8, 14, 2, 14],
    [14, 8, 14, 10, 14],
    [14, 2, 4, 4, 4],
    [14, 10, 14, 10, 14],
    [14, 10, 14, 2, 14],
    [
        0b0111_0000,
        0b0101_0010,
        0b0111_0111,
        0b0001_0010,
        0b0111_0000,
    ],
];

pub fn render(mood: &str, count: u32, frame: u8) -> Image<'static> {
    let mut pixels = Pixels(vec![0; SIZE * SIZE * 4]);
    let step = usize::from(frame % 4);
    let y = match mood {
        "idle" | "locked" | "connected" | "failure" | "disconnected" => 1,
        _ => [1, 0, 1, 2][step],
    };
    pixels.stamp(0, y, BIRD);
    match mood {
        "approval" | "urgent" => {
            pixels.stamp(step % 2, 12 + y, PHONE);
            pixels.badge(
                if mood == "urgent" { RED } else { GOLD },
                COUNTS[count.min(10) as usize],
            );
        }
        "locked" => {
            for pixel in pixels.0.chunks_exact_mut(4) {
                let gray = (pixel[0] as u16 + 2 * pixel[1] as u16 + pixel[2] as u16) / 4;
                pixel[..3].fill(gray as u8);
            }
            pixels.badge(0xc9d9e9, [14, 10, 31, 27, 31]);
        }
        "connected" | "connect" => {
            pixels.stamp(0, 14 + y, HEADSET);
            let tint = if mood == "connected" {
                MINT
            } else {
                [GOLD, 0xffe6a0, GOLD, 0xff9439][step]
            };
            pixels.badge(tint, [10, 31, 14, 4, 4]);
        }
        "terminal" | "observe" => {
            pixels.stamp(1, 11 + y, GLASSES);
            if mood == "terminal" {
                pixels.badge(SKY, [16, 8, 4, 8, if step < 2 { 19 } else { 16 }]);
            } else {
                pixels.badge(0xc7baff, [14, 17, 21, 17, 14]);
            }
        }
        "upload" | "download" => {
            pixels.stamp(25, 24 + 2 * y, LETTER);
            if mood == "upload" {
                pixels.badge(SKY, [4, 14, 21, 4, 4]);
            } else {
                pixels.badge(MINT, [4, 4, 21, 14, 4]);
            }
        }
        "success" => {
            if step == 1 || step == 2 {
                pixels.stamp(27, 27, "...y\n..yyy\n..ygy\nyygggyy\n..ygy\n..yyy\n...y");
            }
            pixels.badge(MINT, [0, 1, 2, 20, 8]);
        }
        "failure" => {
            pixels.stamp(
                3,
                y + 13,
                "..##\n..##\n.####\n.#bb#\n##bb##\n#bwwb#\n#bbbb#\n.####",
            );
            pixels.badge(RED, [14, 14, 4, 0, 4]);
        }
        "disconnected" => {
            // 额角冒汗、眉头紧锁，断线的叉号与普通任务失败的感叹号区分。
            pixels.stamp(
                0,
                y + 6,
                "...##\n..####\n..#bb#\n.#bwwb#\n.#bwwb#\n#bbbbbb#\n#bbbbbb#\n.#bbbb#\n..####",
            );
            pixels.badge(RED, [17, 10, 4, 10, 17]);
        }
        _ => {}
    }
    match mood {
        "idle" if step == 1 => pixels.stamp(9, 15 + y, "##...##\n.#####\n..###"),
        "success" => pixels.stamp(9, 13 + y, "..###\n.#####\n##...##\n#.....#"),
        "disconnected" => {
            pixels.stamp(8, 10 + y, ".....####\n...#####\n.#####\n#######\n##wwww##\n#www##w#\n#www##w#\n##wwww##\n.######");
        }
        _ => {
            let x = if mood == "observe" {
                [11, 12, 11, 10][step]
            } else {
                11
            };
            pixels.stamp(x, 13 + y, ".###\n#####\n###w#\n#####\n#####\n.###");
        }
    }
    Image::new_owned(pixels.0, SIZE as u32, SIZE as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn distinct_icons_and_bounded_animation() {
        let mut stills = HashSet::new();
        for mood in [
            "idle",
            "locked",
            "connected",
            "disconnected",
            "connect",
            "terminal",
            "upload",
            "download",
            "observe",
            "success",
            "failure",
            "approval",
            "urgent",
        ] {
            let still = render(mood, 1, 0);
            assert!(stills.insert(still.rgba().to_vec()), "{mood}");
            assert_eq!(still.rgba(), render(mood, 1, 4).rgba());
            for frame in 0..4 {
                let image = render(mood, 1, frame);
                assert_eq!((image.width(), image.height()), (36, 36));
                assert_eq!(image.rgba().len(), 36 * 36 * 4);
                assert_eq!(image.rgba()[3], 0);
            }
            if !matches!(mood, "locked" | "connected" | "disconnected" | "failure") {
                assert_ne!(still.rgba(), render(mood, 1, 1).rgba(), "{mood}");
            }
        }
    }

    #[test]
    fn transfer_ring_fills_clockwise_and_unknown_size_rotates() {
        for upload in [false, true] {
            let color = if upload { SKY } else { MINT };
            let rgb = ((color << 8) | 255).to_be_bytes();
            let filled = |percent| {
                let img = transfer(upload, Some(percent), 0);
                img.rgba().chunks_exact(4).filter(|p| *p == rgb).count()
            };
            let total = filled(100) - filled(0);
            assert!(total > 200);
            assert_eq!(filled(25) - filled(0), total / 4);
            assert_eq!(filled(50) - filled(0), total / 2);
            let quarter = transfer(upload, Some(25), 0);
            let pixel = |x, y| {
                let i: usize = (y * SIZE + x) * 4;
                &quarter.rgba()[i..i + 4]
            };
            assert_eq!(pixel(28usize, 7usize), rgb);
            assert_ne!(pixel(7usize, 7usize), rgb);
            let mut arcs = HashSet::new();
            for frame in 0..4 {
                let icon = transfer(upload, None, frame);
                assert!(arcs.insert(icon.rgba().to_vec()));
                assert_eq!(icon.rgba()[3], 0);
                assert_ne!(icon.rgba(), transfer(upload, Some(0), frame).rgba());
                assert_ne!(icon.rgba(), transfer(upload, Some(100), frame).rgba());
            }
        }
    }

    #[test]
    fn approvals_show_digits_and_cap_large_counts() {
        for mood in ["approval", "urgent"] {
            let mut digits = HashSet::new();
            for count in 1..=10 {
                assert!(digits.insert(render(mood, count, 0).rgba().to_vec()));
            }
            assert_eq!(render(mood, 10, 0).rgba(), render(mood, u32::MAX, 0).rgba());
        }
    }
}
