"""edition.py: the shared translator asks here where another edition of the program has a function (C2RS_ADDRMAP = usa); see edition_map.py."""
import edition_map


class AddrMap:
    def __init__(self, edition): self.m = edition_map.Map(edition)
    def us2ed(self, a): return self.m.to(a)   # the translator's name for the edition its tables name: here the European one
