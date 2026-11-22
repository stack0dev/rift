# change-cost-breakdown

Kind: change an interface with many callers. Domain: manufacturing cost roll-up (bill of materials). Difficulty: medium. 208 lines. `CostResult` is consumed in six functions.

The change: a unit cost stops being one number and becomes a breakdown into materials, labour and overhead whose total is the old number. The roll-up through assemblies must carry three figures, with the assembly's own overhead still worked out on the components' totals plus its own labour. `quote` must share the margin over the three categories so that the parts add up exactly to the margin: rounded-down shares first, then the missing cents to the largest remainders, ties in a fixed order. `priceImpact` returns a breakdown of differences.

What goes wrong in a careless change: rounding each category's share of the margin on its own (the parts then do not add up); working out overhead per category; forgetting that a component's overhead is part of the assembly's overhead figure, not of its materials. The oracle prints every breakdown with a check that it adds up, and one case where two remainders are equal.

Language independence: both the old result and the new one are plain records of whole numbers, so the same call sites fail to compile in any typed language. The difficulty is an allocation that must add up, done with whole-number division and remainders written out in the code.
