#!/usr/bin/env python3
"""Stage admitted immutable TeamCity inputs; never query a registry."""
import argparse
from pathlib import Path
from published_dependencies import stage

parser = argparse.ArgumentParser()
parser.add_argument('--output', type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[1]
stage(root / 'package.ktm.json', root / 'scripts/targets.json', args.output)
print('Verified complete matrix inputs from admitted TeamCity artifacts')
