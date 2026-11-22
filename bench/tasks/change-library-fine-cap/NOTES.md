# change-library-fine-cap

Kind: change an interface with many callers. Domain: library lending fines. Difficulty: medium. 193 lines. `fineFor` is called from five functions.

The change: the cap on a fine moves from the loan to the member. A loan's charged amount can no longer be worked out from the loan alone; it depends on the member's other loans and on their order. `fineFor` is removed, `StatementLine` gets `uncappedCents` and `chargedCents`, and every function that added up `fineFor` over some set of loans has to be rebuilt on the member's statement:

- `memberTotal`, `isBlocked`, `topDebtors`, `libraryTotal`: sums of charged amounts per member.
- `applyPayment`: pays charged amounts; no entry for a loan charged 0.
- `itemFines`: the hard one. It used to add `fineFor` over the loans of an item. Now it must build the statement of every member who borrowed anything and pick out the lines of that item. Capping the item's own loans, or capping per member only among the loans of that item, gives wrong figures; the check prints item totals and verifies that they add up to the library total.

Language independence: the old and new types are records of text and whole numbers, and removing `fineFor` breaks the same five call sites in any typed language. The difficulty is that a per-item rule became a per-group rule with an order.
