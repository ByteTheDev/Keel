use std::collections::VecDeque;
use std::io::Read;

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let mut grid: Vec<Vec<u8>> = text.lines().map(|l| l.as_bytes().to_vec()).collect();
    let (h, w) = (grid.len(), grid[0].len());
    let find = |c: u8| -> (usize, usize) {
        for (y, row) in grid.iter().enumerate() {
            if let Some(x) = row.iter().position(|&b| b == c) {
                return (y, x);
            }
        }
        unreachable!()
    };
    let (start, goal) = (find(b'S'), find(b'E'));
    let mut parent: Vec<Vec<Option<(usize, usize)>>> = vec![vec![None; w]; h];
    parent[start.0][start.1] = Some(start);
    let mut queue = VecDeque::from([start]);
    while let Some((y, x)) = queue.pop_front() {
        if parent[goal.0][goal.1].is_some() {
            break;
        }
        let dirs: [(isize, isize); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
        for (dy, dx) in dirs {
            let (ny, nx) = (y as isize + dy, x as isize + dx);
            if ny < 0 || nx < 0 || ny >= h as isize || nx >= w as isize {
                continue;
            }
            let (ny, nx) = (ny as usize, nx as usize);
            if grid[ny][nx] == b'#' || parent[ny][nx].is_some() {
                continue;
            }
            parent[ny][nx] = Some((y, x));
            queue.push_back((ny, nx));
        }
    }
    if parent[goal.0][goal.1].is_none() {
        println!("no path");
        return;
    }
    let mut steps = 0;
    let mut at = goal;
    while at != start {
        if at != goal {
            grid[at.0][at.1] = b'*';
        }
        at = parent[at.0][at.1].unwrap();
        steps += 1;
    }
    println!("steps {}", steps);
    for row in grid {
        println!("{}", String::from_utf8(row).unwrap());
    }
}
