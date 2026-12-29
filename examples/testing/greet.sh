#!/bin/sh
stty -echo
printf 'ready\n'
IFS= read -r line
printf 'Hi %s' "$1"
IFS= read -r line
