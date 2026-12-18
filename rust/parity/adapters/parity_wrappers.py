"""Python-side wrappers for function cases whose Workflow function takes a
type JSON cannot carry (a `Path`). Resolved by `py_call.py` through the
adapters directory; each wrapper only converts its arguments and calls the
real function, nothing else.

This module is the registry: the wrappers live in `wrappers/<slice>.py`, one
module per slice (helpers shared by several slices in `wrappers/_common.py`),
and each line below imports one slice module's names, so a case still calls
`parity_wrappers.<name>`. Only `from wrappers.<slice> import *` lines belong
here, one per slice; a new slice appends its line (README.md, "Wrapper
modules"). `test_wrappers.py` checks that no wrapper is defined twice."""
from wrappers.s3a import *  # noqa: F401,F403
from wrappers.s2ab import *  # noqa: F401,F403
from wrappers.s5a import *  # noqa: F401,F403
from wrappers.s3c1 import *  # noqa: F401,F403
from wrappers.s3c2 import *  # noqa: F401,F403
from wrappers.s2c_alpha import *  # noqa: F401,F403
from wrappers.s5b import *  # noqa: F401,F403
from wrappers.s5c import *  # noqa: F401,F403
from wrappers.s5d import *  # noqa: F401,F403
from wrappers.s5e import *  # noqa: F401,F403
from wrappers.s3b import *  # noqa: F401,F403
from wrappers.s3c3 import *  # noqa: F401,F403
from wrappers.s3c4a import *  # noqa: F401,F403
from wrappers.s3c4b import *  # noqa: F401,F403
from wrappers.gp1 import *  # noqa: F401,F403
from wrappers.gp2 import *  # noqa: F401,F403
from wrappers.gp3 import *  # noqa: F401,F403
from wrappers.fg import *  # noqa: F401,F403
from wrappers.p1 import *  # noqa: F401,F403
from wrappers.s5f import *  # noqa: F401,F403
from wrappers.s5g import *  # noqa: F401,F403
from wrappers.pyast import *  # noqa: F401,F403
from wrappers.p2 import *  # noqa: F401,F403
from wrappers.p3 import *  # noqa: F401,F403
from wrappers.s5h import *  # noqa: F401,F403
from wrappers.s5i import *  # noqa: F401,F403
from wrappers.s5j import *  # noqa: F401,F403
from wrappers.s5k import *  # noqa: F401,F403
from wrappers.s5l import *  # noqa: F401,F403
from wrappers.s5m import *  # noqa: F401,F403
from wrappers.p4 import *  # noqa: F401,F403
from wrappers.s5n import *  # noqa: F401,F403
from wrappers.s5o import *  # noqa: F401,F403
from wrappers.s5p import *  # noqa: F401,F403
from wrappers.s5q import *  # noqa: F401,F403
from wrappers.r1 import *  # noqa: F401,F403
from wrappers.p7 import *  # noqa: F401,F403
from wrappers.p5a import *  # noqa: F401,F403
from wrappers.p5b1 import *  # noqa: F401,F403
from wrappers.p5b2 import *  # noqa: F401,F403
from wrappers.p5d import *  # noqa: F401,F403
from wrappers.fg1 import *  # noqa: F401,F403
from wrappers.fg2 import *  # noqa: F401,F403
from wrappers.bk1 import *  # noqa: F401,F403
from wrappers.rt1 import *  # noqa: F403
from wrappers.bk2 import *  # noqa: F401,F403
from wrappers.rt1 import *  # noqa: F403
from wrappers.rt2 import *
from wrappers.rt3 import *
