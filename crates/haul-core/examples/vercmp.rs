// Reads "a b" pairs on stdin and prints haul's vercmp result (-1/0/1).
use std::io::BufRead;
fn main() {
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let mut it = line.split_whitespace();
        if let (Some(a), Some(b)) = (it.next(), it.next()) {
            println!("{}", haul_core::vercmp::vercmp(a, b) as i8);
        }
    }
}
