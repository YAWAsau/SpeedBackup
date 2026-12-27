#!/system/bin/sh
# Run in a fresh scratch directory with the candidate at ./tar.
set -eu
mkdir fixture
cd fixture
mkfifo pipe
for action in stable touch transient excluded add delete replace chmod grow truncate overwrite nested; do
  mkdir -p data/sub
  chmod 755 data
  dd if=/dev/zero of=data/sub/a bs=1048576 count=4 2>/dev/null
  echo small >data/b
  ../tar --sort=name --exclude='*.skip' -cpf - -C "$PWD" -- data >pipe 2>err &
  pid=$!
  exec 7<pipe
  dd bs=4096 count=1 <&7 >archive 2>/dev/null
  sleep 0.05
  expect=1
  case "$action" in
    stable) expect=0 ;;
    touch) touch data; expect=0 ;;
    transient) touch data/tmp; rm data/tmp; expect=0 ;;
    excluded) touch data/new.skip; expect=0 ;;
    add) touch data/new ;;
    delete) rm data/b ;;
    replace) echo other >other; mv other data/b ;;
    chmod) chmod 700 data ;;
    grow) echo append >>data/sub/a ;;
    truncate) echo tiny >data/sub/a ;;
    overwrite) exec 8<>data/sub/a; echo altered >&8; exec 8>&- ;;
    nested) touch data/sub data; expect=0 ;;
  esac
  cat <&7 >>archive
  exec 7<&-
  rc=0
  wait "$pid" || rc=$?
  echo "$action rc=$rc"
  cat err
  if [ "$expect" = 0 ]; then
    test "$rc" = 0
    mkdir out
    ../tar -xpf archive -C out
    cmp data/sub/a out/data/sub/a
    cmp data/b out/data/b
    test ! -e out/data/new.skip
    rm -r out
  else
    test "$rc" -ne 0
  fi
  rm -r data
done

# Closed supervisor fd or rejected fscreate must restore the source IDs.
# A private status pipe must never signal success on either failure.
mkdir private
echo ok >private/file
chown 10456:10456 private
chown 10456:14567 private/file
../tar --numeric-owner -cf private.tar private
for ack in 99999 8; do
  mkdir check
  cat pipe >response &
  reader=$!
  SPEEDBACKUP_PRIVATE_PIPE=$ack SPEEDBACKUP_PRIVATE_LABEL=u:object_r:app_data_file:s0:c99999999 \
    ../tar -xmpf private.tar --numeric-owner --no-same-owner --owner=10456 --group=10456 -C check 8>pipe
  wait "$reader"
  test ! -s response
  test "$(stat -c %u:%g check/private/file)" = 10456:14567
  cmp private/file check/private/file
  rm -r check
done
echo "private fallback passed"
