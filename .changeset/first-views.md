---
'latkit': minor
---

First views open sooner, and live recordings store faster.

- A fit waits only for the pipelines of the marks it measures, and mark pipelines compile alongside the backdrop's. A view frames its data and draws its vertices and tiles while edge pipelines compile.
- The frame in which a fit places the camera fetches its tiles. A camera that comes to rest during a frame, after a fit, a flight, or the last of a wheel's motion, gets its tiles without waiting for other input.
- `load({ workers: true })` starts the workers that run views' jobs before a job needs them.
- The OPFS store writes the files of one turn together, several at a time.

The menu key and Shift+F10 emit `menu` with the row the keys point at, or no row. They no longer list the row under the pointer. Rust's `Browser::set_jobs` takes the number of workers.
