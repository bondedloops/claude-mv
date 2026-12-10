SHELL := /bin/bash

.PHONY: test check

test:
	/bin/bash tests/run.sh

check:
	/bin/bash -n claude-mv
	/bin/bash -n tests/run.sh
