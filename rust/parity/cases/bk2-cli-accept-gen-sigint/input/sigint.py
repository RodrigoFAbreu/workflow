#!/usr/bin/env python3
import os, signal, time
os.kill(os.getppid(), signal.SIGINT)
time.sleep(2)
