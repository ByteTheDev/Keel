One code path takes lock A then B; another takes B then A. They run one after the other, so
this run does not deadlock, but the two paths can deadlock when they overlap.
