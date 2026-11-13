---
name: clean-code
description: Clean-code standards instruction derived from Martin Fowler's work (Beck design rules, function length, code smells, self-testing/TDD, explicitness, technical debt). Use when writing, reviewing, or refactoring code.
---

# Clean code standards

Fowler-based standards, in priority order.

## 1. Beck's four rules of simple design (priority order)

1. **Passes all tests.**
2. **Reveals intention** — code should be easy to understand; express your purpose in the code.
3. **No duplication** — DRY / "once and only once"; watch for hidden duplication like parallel class hierarchies.
4. **Fewest elements** — remove anything that does not serve the first three rules.

The order matters: "passes the tests" outranks everything. Nothing is added for speculative future flexibility (YAGNI).

## 2. Function length: intention vs implementation

- When you must read a fragment of code to figure out *what* it is doing, extract it into a function and name it after that "what".
- Short functions are the *result* of intention-revealing naming, not a goal in itself.
- Prefer small, well-named methods (Composed Method) over long inline bodies.

## 3. Code smells → refactor

- Smells are surface indications of deeper problems: long functions, data clumps (repeated value groups should become a type), duplicated logic, speculative generality, message chains.
- Refactor via small, behavior-preserving transformations; keep the system working after each step and run the tests after each step.
- Do not refactor unrelated code in the same change as feature work — keep commits atomic.

## 4. Self-testing code / TDD

- Automated tests must be runnable with a single command.
- Write the failing test first, watch it fail, then implement; run the suite again.
- Code that is not testable is unacceptable — structure for testability.

## 5. Explicitness over cleverness

- Explicit, straightforward code beats clever/flexible abstractions.
- YAGNI: do not build speculative flexibility; it usually makes the system harder to modify.
- Favor plain structures until measurements justify more machinery.

## 6. Technical debt

- Cruft (internal quality deficiencies) makes future features cost more — the "interest" on the debt.
- Pay quality forward: leave the codebase cleaner than you found it.

## Sources (Martin Fowler)

- Refactoring Guide (refactoring.com) — behavior-preserving transformations
- FunctionLength / Composed Regex — intention vs implementation
- BeckDesignRules — four rules of simple design
- CodeSmell / DataClump — smell signals
- SelfTestingCode / TestDrivenDevelopment — tests first
- To Be Explicit — explicitness
- Yagni — no speculative flexibility
- TechnicalDebt / DesignStamina Hypothesis — quality pays forward
