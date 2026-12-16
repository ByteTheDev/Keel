# Bank ledger
Each stdin line is a command:
`open NAME`, `deposit NAME AMT`, `withdraw NAME AMT`, `transfer FROM TO AMT`.
Blank lines are ignored. A failing command changes nothing and prints `line N: MSG`, checked in
this order:
1. wrong word or argument count: `bad command`
2. AMT not a positive integer: `bad amount`
3. `open` of an existing account: `account NAME exists`
4. an unknown account (FROM before TO): `no account NAME`
5. balance too low: `insufficient funds in NAME`
At the end print every account as `NAME BALANCE`, sorted by name.
