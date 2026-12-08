---
'latkit': minor
---

A domain over every value spans each row's own scale, and a view reports the domains its colors map through.

- Changed: `domain('all')` takes a field times a value plus a value, where each value is a number or reads fields without frames, of the row or joined to it. `field('v').mul(field('base')).colormap('viridis').domain('all')` spans every row's values at its own base, in a row's color or in each sample's color along a trace. It took a field alone. Over a field without frames it fits the values shown, as it did for a field alone.
- Added: `view.domains`, the ends of the domain each mark's color maps through: a fixed domain, every value, or the values a line on a plot draws. A `domains` event reports each change. A domain fitted to a mark's rows is `null`.
