/// A rectangle produced by the squarified treemap algorithm.
#[derive(Debug, Clone, Copy)]
pub struct Tile {
    pub key: usize,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct TreemapItem {
    pub key: usize,
    pub value: u64,
}

fn worst_ratio(row: &[f64], side: f64) -> f64 {
    if row.is_empty() || side <= 0.0 {
        return f64::INFINITY;
    }
    let sum: f64 = row.iter().sum();
    if sum <= 0.0 {
        return f64::INFINITY;
    }
    let max = row.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = row.iter().copied().fold(f64::INFINITY, f64::min);
    let side2 = side * side;
    (side2 * max / (sum * sum)).max(sum * sum / (side2 * min))
}

/// Squarified treemap. Coordinates are normalized to 0.0..=1.0.
pub fn squarify(items: &[TreemapItem]) -> Vec<Tile> {
    let total: f64 = items.iter().map(|item| item.value as f64).sum();
    if total <= 0.0 {
        return Vec::new();
    }

    let mut pending: Vec<(usize, f64)> = items
        .iter()
        .map(|item| (item.key, item.value as f64 / total))
        .filter(|(_, area)| *area > 0.0)
        .collect();
    pending.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let mut tiles = Vec::with_capacity(pending.len());
    let (mut x, mut y, mut w, mut h) = (0.0f64, 0.0f64, 1.0f64, 1.0f64);

    while !pending.is_empty() {
        let short = w.min(h);
        let mut row: Vec<(usize, f64)> = vec![pending[0]];
        let mut next = 1;
        while next < pending.len() {
            let mut trial = row.clone();
            trial.push(pending[next]);
            let trial_areas: Vec<f64> = trial.iter().map(|(_, a)| *a).collect();
            let row_areas: Vec<f64> = row.iter().map(|(_, a)| *a).collect();
            if worst_ratio(&trial_areas, short) <= worst_ratio(&row_areas, short) {
                row = trial;
                next += 1;
            } else {
                break;
            }
        }

        let row_sum: f64 = row.iter().map(|(_, a)| *a).sum();
        let row_len = row.len();

        if w >= h {
            // Lay the row out as a vertical strip on the left.
            if h <= 0.0 {
                break;
            }
            let strip_w = (row_sum / h).min(w);
            let mut cy = y;
            for (key, area) in row {
                let tile_h = if strip_w > 0.0 { (area / strip_w).min(y + h - cy) } else { 0.0 };
                tiles.push(Tile { key, x, y: cy, w: strip_w, h: tile_h });
                cy += tile_h;
            }
            x += strip_w;
            w -= strip_w;
        } else {
            // Lay the row out as a horizontal strip on the top.
            if w <= 0.0 {
                break;
            }
            let strip_h = (row_sum / w).min(h);
            let mut cx = x;
            for (key, area) in row {
                let tile_w = if strip_h > 0.0 { (area / strip_h).min(x + w - cx) } else { 0.0 };
                tiles.push(Tile { key, x: cx, y, w: tile_w, h: strip_h });
                cx += tile_w;
            }
            y += strip_h;
            h -= strip_h;
        }

        pending = pending[row_len..].to_vec();
        if w <= 0.0 || h <= 0.0 {
            break;
        }
    }

    tiles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_cover_the_canvas_without_overlap() {
        let items = vec![
            TreemapItem { key: 0, value: 50 },
            TreemapItem { key: 1, value: 30 },
            TreemapItem { key: 2, value: 15 },
            TreemapItem { key: 3, value: 5 },
        ];
        let tiles = squarify(&items);
        assert_eq!(tiles.len(), 4);

        let total_area: f64 = tiles.iter().map(|tile| tile.w * tile.h).sum();
        assert!((total_area - 1.0).abs() < 1e-6, "area was {total_area}");

        for tile in &tiles {
            assert!(tile.x >= -1e-6 && tile.y >= -1e-6);
            assert!(tile.x + tile.w <= 1.0 + 1e-6);
            assert!(tile.y + tile.h <= 1.0 + 1e-6);
        }

        for i in 0..tiles.len() {
            for j in (i + 1)..tiles.len() {
                let a = &tiles[i];
                let b = &tiles[j];
                let overlap_x = (a.x.max(b.x)) < ((a.x + a.w).min(b.x + b.w)) - 1e-6;
                let overlap_y = (a.y.max(b.y)) < ((a.y + a.h).min(b.y + b.h)) - 1e-6;
                assert!(!(overlap_x && overlap_y), "tiles {i} and {j} overlap");
            }
        }
    }
}
