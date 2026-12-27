---
type: added
---

Added `[inspect.budgets]` in `kelva.toml` along with `kelvac inspect --check` and repeatable `--budget <metric=limit>` CLI flags that exit with code `2` and populate `FlightRecord.budget_violations`. Added `LongTaskEntry` script attribution (`function_name`, `line`, `column`) and quoted selector or text arguments in `kelvac inspect --do`.
