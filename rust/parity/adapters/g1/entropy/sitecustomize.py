"""Feed the frozen secrets call fixed raw entropy without editing its code."""
import os

seed = os.environ["PARITY_G1_TOKEN_BYTES"].encode()


def urandom(size):
    assert size == len(seed) == 16
    return seed


os.urandom = urandom
