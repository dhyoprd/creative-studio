//! Who is who: giving each of several people one of the faces in a Frame, so
//! that all together are as alike as can be.

use crate::faces::Similarity;

/// Which column each row gets, given how alike each row is to each column. No
/// column is given to two rows, as many rows as can have one, and the
/// similarities add up to the most there is.
///
/// It is the Hungarian method: rows get their columns one by one, and those
/// that already have one make way if that is better for all. `row_cost` and
/// `column_cost` keep every choice that was made worth its price.
pub(crate) fn best_match(alike: &[Vec<Similarity>]) -> Vec<Option<usize>> {
    let (rows, columns) = (alike.len(), alike.first().map_or(0, Vec::len));
    if rows > columns {
        // Each column gets a row, and the rows left over none.
        let turned: Vec<Vec<Similarity>> = (0..columns)
            .map(|column| alike.iter().map(|row| row[column]).collect())
            .collect();
        let mut matched = vec![None; rows];
        for (column, row) in best_match(&turned).into_iter().enumerate() {
            if let Some(row) = row {
                matched[row] = Some(column);
            }
        }
        return matched;
    }
    let cost = |row: usize, column: usize| -i64::from(alike[row][column].millionths());
    let mut row_cost = vec![0_i64; rows];
    let mut column_cost = vec![0_i64; columns];
    // Which row has each column.
    let mut holder: Vec<Option<usize>> = vec![None; columns];
    for new in 0..rows {
        // The least that it costs to free each column, and by way of which.
        let mut least = vec![i64::MAX; columns];
        let mut from: Vec<Option<usize>> = vec![None; columns];
        let mut settled = vec![false; columns];
        let (mut row, mut last) = (new, None);
        let free = loop {
            let mut next: Option<usize> = None;
            for column in (0..columns).filter(|&column| !settled[column]) {
                let price = cost(row, column) - row_cost[row] - column_cost[column];
                if price < least[column] {
                    least[column] = price;
                    from[column] = last;
                }
                if next.is_none_or(|next| least[column] < least[next]) {
                    next = Some(column);
                }
            }
            // There are as many columns as rows, so one is left.
            let Some(next) = next else { return Vec::new() };
            let price = least[next];
            row_cost[new] += price;
            for column in 0..columns {
                match (settled[column], holder[column]) {
                    (true, Some(holder)) => {
                        row_cost[holder] += price;
                        column_cost[column] -= price;
                    }
                    _ => least[column] -= price,
                }
            }
            settled[next] = true;
            last = Some(next);
            match holder[next] {
                Some(holder) => row = holder,
                None => break next,
            }
        };
        // Everybody on the way moves up by one.
        let mut column = free;
        while let Some(before) = from[column] {
            holder[column] = holder[before];
            column = before;
        }
        holder[column] = Some(new);
    }
    let mut matched = vec![None; rows];
    for (column, row) in holder.into_iter().enumerate() {
        if let Some(row) = row {
            matched[row] = Some(column);
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matched(alike: &[&[i32]]) -> Vec<Option<usize>> {
        let row = |row: &&[i32]| {
            let alike = row.iter().map(|&percent| percent * 10_000);
            alike
                .map(|n| Similarity::from_millionths(n).unwrap())
                .collect()
        };
        best_match(&alike.iter().map(row).collect::<Vec<_>>())
    }

    #[test]
    fn each_gets_the_face_most_like_them() {
        assert_eq!(matched(&[&[10, 90, 20]]), [Some(1)]);
        assert_eq!(matched(&[&[10, 90], &[80, 20]]), [Some(1), Some(0)]);
    }

    /// Both are most like the first face, and the second of them loses more
    /// by going without.
    #[test]
    fn one_makes_way_if_that_is_better_for_all() {
        assert_eq!(matched(&[&[90, 80], &[85, 10]]), [Some(1), Some(0)]);
    }

    #[test]
    fn a_face_is_only_one_persons_and_some_may_get_none() {
        assert_eq!(matched(&[&[60], &[90], &[30]]), [None, Some(0), None]);
        assert_eq!(matched(&[&[], &[]]), [None, None]);
        assert!(matched(&[]).is_empty());
    }

    /// Somebody who has changed beyond recognition is still there.
    #[test]
    fn a_face_like_nobody_is_given_to_somebody() {
        assert_eq!(matched(&[&[-50]]), [Some(0)]);
    }

    #[test]
    fn no_other_match_is_better() {
        // Numbers without a pattern.
        let mut number = 7_i64;
        let mut next = || {
            number = (number * 1_103_515_245 + 12_345) % 2_147_483_648;
            (number / 65_536 % 201 - 100) as i32
        };
        for (rows, columns) in [(3, 3), (3, 5), (4, 4), (5, 3), (2, 6)] {
            for _ in 0..50 {
                let table: Vec<Vec<i32>> = (0..rows)
                    .map(|_| (0..columns).map(|_| next()).collect())
                    .collect();
                let lines: Vec<&[i32]> = table.iter().map(Vec::as_slice).collect();
                let found = matched(&lines);
                let given = found.iter().flatten().count();
                assert_eq!(given, rows.min(columns), "{table:?}");
                let pairs = found.iter().enumerate();
                let sum = pairs
                    .filter_map(|(row, column)| Some(table[row][(*column)?]))
                    .sum();
                assert_eq!(
                    best_sum(&table, 0, &mut Vec::new()),
                    (given, sum),
                    "{table:?}"
                );
            }
        }
    }

    /// The most rows that get a column and the best sum of those, by trying
    /// everything.
    fn best_sum(table: &[Vec<i32>], row: usize, taken: &mut Vec<usize>) -> (usize, i32) {
        let Some(line) = table.get(row) else {
            return (0, 0);
        };
        let mut best = best_sum(table, row + 1, taken);
        for (column, alike) in line.iter().enumerate() {
            if !taken.contains(&column) {
                taken.push(column);
                let (count, sum) = best_sum(table, row + 1, taken);
                best = best.max((count + 1, sum + alike));
                taken.pop();
            }
        }
        best
    }
}
