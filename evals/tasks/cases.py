from dataclasses import dataclass


@dataclass(frozen=True)
class Case:
    id: str
    category: str
    goal: str
    initial: dict[str, str]
    edits: dict[str, str]
    assertion: str
    split: str = "dev"
    fault: str = ""


def single(id, category, goal, before, after, assertion, split="dev", fault=""):
    return Case(id, category, goal, {"app.py": before}, {"app.py": after}, assertion, split, fault)


def fix(id, goal, before, after, assertion, split="dev"):
    return single(id, "fix", goal, before, after, assertion, split)


def feature(id, goal, body, assertion, split="dev"):
    return single(id, "feature", goal, "", body, assertion, split)


CASES = [
    fix("inclusive-threshold", "Count people aged 18 or more as adults.",
        "def adult(age): return age > 18\n", "def adult(age): return age >= 18\n",
        "assert not adult(17) and adult(18) and adult(100)"),
    fix("negative-rounding", "Use integer floor when dividing a balance.",
        "def average(total, count): return int(total / count)\n",
        "def average(total, count): return total // count\n",
        "assert average(-5, 2) == -3 and average(5, 2) == 2"),
    fix("empty-mean", "Return zero for an empty collection.",
        "def mean(xs): return sum(xs) / len(xs)\n",
        "def mean(xs): return sum(xs) / len(xs) if xs else 0\n",
        "assert mean([]) == 0 and mean([1, 2]) == 1.5"),
    fix("input-preserved", "Return a sorted copy without mutating the caller's list.",
        "def order(xs): xs.sort(); return xs\n", "def order(xs): return sorted(xs)\n",
        "xs = [2, 1]; assert order(xs) == [1, 2] and xs == [2, 1]"),
    fix("casefold-lookup", "Match names using Unicode case folding.",
        "def same(a, b): return a.lower() == b.lower()\n",
        "def same(a, b): return a.casefold() == b.casefold()\n",
        "assert same('Straße', 'STRASSE') and not same('x', 'y')", "holdout"),
    fix("ordered-dedup", "Remove duplicates while preserving first occurrence.",
        "def unique(xs): return list(set(xs))\n",
        "def unique(xs): return list(dict.fromkeys(xs))\n",
        "assert unique([8, 2, 8, 7, 2]) == [8, 2, 7] and unique([]) == []", "holdout"),
    feature("slug", "Add slug(text) to lowercase, split whitespace and join words with hyphens.",
            "def slug(text): return '-'.join(text.lower().split())\n",
            "assert slug('  Blue\t Whale ') == 'blue-whale' and slug(' ') == ''"),
    feature("clamp", "Add clamp(value, low, high) with inclusive limits.",
            "def clamp(value, low, high): return min(max(value, low), high)\n",
            "assert [clamp(x, 0, 4) for x in (-1, 2, 9)] == [0, 2, 4]"),
    feature("running-total", "Add totals(values) to return prefix sums.",
            "def totals(values):\n    from itertools import accumulate\n    return list(accumulate(values))\n",
            "assert totals([1, -2, 4]) == [1, -1, 3] and totals([]) == []"),
    feature("histogram", "Add count_words(words) that maps each word to its count.",
            "def count_words(words):\n    from collections import Counter\n    return dict(Counter(words))\n",
            "assert count_words(['b', 'a', 'b']) == {'b': 2, 'a': 1} and count_words([]) == {}"),
    feature("safe-lookup", "Add first_match(items, predicate, default) with short circuiting.",
            "def first_match(items, predicate, default=None):\n    return next((item for item in items if predicate(item)), default)\n",
            "assert first_match(iter([1, 2, 3]), lambda x: x > 1) == 2; assert first_match([], bool, 9) == 9", "holdout"),
    feature("chunk-list", "Add chunks(xs, size) with a final partial chunk and reject nonpositive sizes.",
            "def chunks(xs, size):\n    if size <= 0: raise ValueError('size must be positive')\n    return [xs[i:i + size] for i in range(0, len(xs), size)]\n",
            "assert chunks([1, 2, 3], 2) == [[1, 2], [3]]\ntry: chunks([], 0)\nexcept ValueError: pass\nelse: raise AssertionError('zero size')", "holdout"),
    Case("move-conversion", "cross_file", "Move the Celsius conversion to units.py and delegate to it.",
         {"app.py": "def fahrenheit(c): return c * 1.8 + 32\n", "units.py": ""},
         {"app.py": "from units import c_to_f as fahrenheit\n", "units.py": "def c_to_f(c): return c * 1.8 + 32\n"},
         "from units import c_to_f\nassert fahrenheit is c_to_f and fahrenheit(0) == 32 and fahrenheit(100) == 212"),
    Case("new-parser-module", "cross_file", "Create parser.py and use it to parse comma-separated integers.",
         {"app.py": "def parse(text): return [int(text)]\n"},
         {"app.py": "from parser import parse_list as parse\n",
          "parser.py": "def parse_list(text): return [int(x) for x in text.split(',') if x.strip()]\n"},
         "from parser import parse_list\nassert parse is parse_list and parse('1, 2,, -3') == [1, 2, -3]"),
    Case("config-default", "cross_file", "Use a config-module default of three retries and preserve explicit zero.",
         {"app.py": "def retries(n=None): return n or 1\n", "config.py": "DEFAULT_RETRIES = 1\n"},
         {"app.py": "from config import DEFAULT_RETRIES\ndef retries(n=None): return DEFAULT_RETRIES if n is None else n\n",
          "config.py": "DEFAULT_RETRIES = 3\n"},
         "from config import DEFAULT_RETRIES\nassert DEFAULT_RETRIES == retries() == 3 and retries(0) == 0"),
    Case("normalize-pair", "cross_file", "Share identifier normalization between an entry point and a nested package.",
         {"app.py": "def key(text): return text.upper()\n", "internals/names.py": "def normalize(text): return text\n"},
         {"app.py": "from internals.names import normalize as key\n",
          "internals/names.py": "def normalize(text): return text.strip().casefold()\n"},
         "from internals.names import normalize\nassert key is normalize and key('  Straße ') == 'strasse'", "holdout"),
    single("before-intent", "recovery", "Square the input.", "def square(x): return x\n",
           "def square(x): return x * x\n", "assert square(-3) == 9", fault="before_intent"),
    single("after-write", "recovery", "Scale values from percent to ratio.", "def ratio(x): return x\n",
           "def ratio(x): return x / 100\n", "assert ratio(25) == 0.25", fault="after_write"),
    single("stale-check", "recovery", "Trim surrounding whitespace from text.", "def clean(s): return s\n",
           "def clean(s): return s.strip()\n", "assert clean(' x ') == 'x'", fault="stale_check"),
    single("command-interrupted", "recovery", "Return the absolute value.", "def magnitude(x): return x\n",
           "def magnitude(x): return abs(x)\n", "assert magnitude(-5) == 5", "holdout", "command_interrupted"),
]
