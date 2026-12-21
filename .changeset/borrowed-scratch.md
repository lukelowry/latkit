---
'latkit': patch
---

latkit holds less GPU memory beside its pages, and gives it back.

- Changed: passes borrow their scratch from one pool. Sorts, lists, and probes that run one after another share stores, and a store nothing used for 120 frames is freed, or sooner when a pass needs a larger one. A height order sorting in the background holds its scratch only until it lands.
- Changed: the screen records of strokes are made again smaller once frames use at most a quarter of them for 120 frames.
- Changed: a word store past 8 MiB takes whole layers of 8 MiB. It took a power of two of them.
- Changed: assigning `view.scene` the scene the view already has costs one comparison of its text. The scene is not read again.
