MOD = 1000000007
STEPS = 1000000
COUNT = 1000
UPDATES = 200000
CALLS = 1000000


class Account:
    def __init__(self, id, balance):
        self.id = id
        self.balance = balance
        self.history = []


acct = Account(1, 0)
for i in range(STEPS):
    d = (i * 7 + 3) % 1000
    acct.balance = (acct.balance + d) % MOD
    acct.history.append(d)

accounts = [Account(i, i) for i in range(COUNT)]
for i in range(UPDATES):
    a = accounts[i % COUNT]
    a.balance = (a.balance + i) % MOD
    a.history.append(i % 1000)
accounts_sum = 0
for a in accounts:
    accounts_sum = (accounts_sum + a.balance + len(a.history)) % MOD

table = [x * x % 1000 for x in range(1000)]


def lookup(i):
    return table[i % 1000] + i % 7


grown = []
for i in range(CALLS):
    grown.append(lookup(i))
grown_sum = 0
for x in grown:
    grown_sum = (grown_sum + x) % MOD

scaled = [(x * 3 + 1) % MOD for x in acct.history]
folded = 7
for x in scaled:
    folded = (folded * 31 + x) % MOD

print(acct.balance, len(acct.history), accounts_sum, folded, grown_sum)
