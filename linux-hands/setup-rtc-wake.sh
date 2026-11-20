#!/usr/bin/env bash
# Lets Alfred's alarms wake the laptop from suspend: gives the wheel group write
# access to the hardware wake clock (/sys/class/rtc/rtc0/wakealarm), now and on
# every boot. Run once:  sudo bash setup-rtc-wake.sh
set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }
cat > /etc/udev/rules.d/99-alfred-rtc-wakealarm.rules <<'RULE'
# Alfred (linux-hands timer tool) sets wake alarms for its timers and reminders.
ACTION=="add", SUBSYSTEM=="rtc", KERNEL=="rtc0", RUN+="/usr/bin/chgrp wheel /sys/class/rtc/rtc0/wakealarm", RUN+="/usr/bin/chmod g+w /sys/class/rtc/rtc0/wakealarm"
RULE
chgrp wheel /sys/class/rtc/rtc0/wakealarm
chmod g+w /sys/class/rtc/rtc0/wakealarm
ls -l /sys/class/rtc/rtc0/wakealarm
echo "Done: Alfred's alarms can now wake the laptop."
