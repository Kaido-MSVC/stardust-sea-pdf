//! 僅供 rustc -O 獨立編譯。正式工作區不載入此檔。
#![forbid(unsafe_code)]
use std::{hint::black_box, time::Instant};

fn up(x: f64) -> f64 {
    let bits = x.to_bits();
    if x == 0. {
        f64::from_bits(1)
    } else if x.is_sign_positive() {
        f64::from_bits(bits + 1)
    } else {
        f64::from_bits(bits - 1)
    }
}

fn legacy(x: f64) -> [u64; 2] {
    [(-up(-x)).to_bits(), up(x).to_bits()]
}

#[cfg(modern)]
fn standard(x: f64) -> [u64; 2] {
    [x.next_down().to_bits(), x.next_up().to_bits()]
}

fn run(input: &[f64], step: impl Fn(f64) -> [u64; 2]) -> u64 {
    let mut sum = 0u64;
    for _ in 0..128 {
        for &x in black_box(input) {
            let [a, b] = step(x);
            sum = sum.wrapping_add(a ^ b.rotate_left(19));
        }
    }
    black_box(sum)
}

fn main() {
    let mut values = vec![
        0.,
        -0.,
        f64::MAX,
        -f64::MAX,
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        f64::from_bits(1),
        -f64::from_bits(1),
    ];
    let mut seed = 12345u64;
    for _ in 0..65536 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let x = f64::from_bits(seed);
        if x.is_finite() {
            values.push(x);
        }
    }
    #[cfg(modern)]
    for &x in &values {
        assert_eq!(legacy(x), standard(x));
    }
    let modern = std::env::args().nth(1).as_deref() == Some("std");
    let timed = || {
        if modern {
            #[cfg(modern)]
            {
                return run(&values, standard);
            }
            #[cfg(not(modern))]
            panic!("此執行檔只提供原寫法");
        }
        run(&values, legacy)
    };
    let reference = timed();
    let start = Instant::now();
    let result = timed();
    let us = start.elapsed().as_micros();
    assert_eq!(result, reference);
    println!("{} {result:016x} {us}", values.len());
}
