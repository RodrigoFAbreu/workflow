#!/usr/bin/env python3
import os
print(sorted(os.listdir('/proc/self/fd')))
raise SystemExit(4)
