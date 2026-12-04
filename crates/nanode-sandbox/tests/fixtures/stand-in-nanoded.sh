#!/bin/sh
# Stand-in for nanoded in the fake-only Daytona tests: records that it ran
# and with which arguments, then idles until its process group is killed.
echo "$$ $*" >> "$NANODE_HOME/stand-in-daemon.log"
exec sleep 2147483647
