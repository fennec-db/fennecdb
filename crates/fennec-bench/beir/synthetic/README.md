# A synthetic BEIR-shaped dataset

Made-up words from a seed, written by `../synthetic.py`, which says how; no
one's text and no model's vectors. `make beir BEIR=crates/fennec-bench/beir/synthetic`
runs every way of ranking on it for `make bench-smoke`; its nDCG measures
nothing and no page quotes it. Regenerate it with the script, never by hand.
