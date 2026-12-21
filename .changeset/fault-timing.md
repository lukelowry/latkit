---
'latkit': minor
---

A trace over its budget keeps the times of what it draws.

- Changed: a line along the axis that may hold fewer entries than its frames spends them where rows move. A still stretch draws as wide buckets. The bucket with the widest spread draws as its eight entries below, down to frames, until the budget is spent. It was one level for the whole window.
- Changed: a bucket wider than a pixel column draws as its range, from its first frame's coordinate to its last. It was two lines through bucket midpoints, which drew a change before it happened.
- Changed: a coarser tile standing in for one that loads draws its range over only the frames still missing.
- Changed: `Sample.frame` on a bucket is its first frame. It was the middle one.
- Added: `Sample.frames`, how many frames a hit stands for.
