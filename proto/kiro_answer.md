The loop loses the target in two ways. Once it commits to a wrong cell, every later step is confidently wrong, and a border can split a small element so that no single cell holds all of it. The changes below are ranked by expected gain per effort.

1. **Beam search with width 2 (fixes b, partly c).** At each level, keep the two most probable cells when the second one has meaningful probability, instead of only the argmax. Run both branches in parallel so latency stays near one call per level. The sibling-button and wrong-half failures are likely cases where the top choice was wrong with moderate confidence and the second branch still held the target. Effort is low to medium and gain is high.

2. **Overlapping cells (fixes a and c).** Split each region into a 2x2 grid whose cells overlap by 20 to 25 percent of the cell size. Any element smaller than the overlap lies fully inside at least one cell, which removes the "split across two images" ambiguity. The tiny links at the top of the page would no longer sit on a border at the 960x540 level. Effort is low and gain is medium to high.

3. **Context padding (fixes b).** Send each cell with a margin of about half its size on every side, and draw a thin outline on the true cell boundary. The model then sees the neighbouring labels, such as "Manage choices" next to "Decline all", which anchors the row decision. Your notes show padded overlays performed worse, but padded cells were never tested. Effort is low and gain is medium, with uncertainty.

4. **Shifted-grid ensemble for the last levels (fixes c).** Run the final two or three levels on two or three grids offset by half a cell, then take the median of the resulting points. A shifted border no longer cuts through the button, so one bad boundary does not decide the answer. Effort is low and gain is medium.

5. **Verification gate on clef confidence (fixes b and c).** When clef confidence is below about 0.5, ask a yes/no question: is the target fully visible in this crop? If the answer is no, switch to the other beam branch. Effort is medium and gain is medium. It adds about one call per uncertain step.

**Ceiling.** With 10 targets, one miss costs 10 points, so 10/10 needs zero failures on this set. Items 1 and 2 together should reach 9/10 at low risk. Reaching 10/10 probably needs beam search plus verification, which pushes cost to about 10 to 12 calls per target, at the top of your budget. Your sample is small, so treat any 10/10 result as one run and repeat it on more targets before trusting it.

Summary: I listed five changes to the clicking loop, ranked by how much they should help versus how hard they are to build. Keeping two candidate cells alive and overlapping the cells are the two I would try first.
