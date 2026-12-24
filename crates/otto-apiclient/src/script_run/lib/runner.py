import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, here)
import otto

otto._run(os.path.join(here, "script.py"))
