#!/bin/sh
set -eu

KARCH=${KARCH:?}
IMAGE=${IMAGE:?}
KERNEL=${KERNEL:?}
LIMINE_DIR=${LIMINE_DIR:?}
LIMINE_CONF=${LIMINE_CONF:?}

case "$KARCH" in
    x86_64)      EFI_BINS="BOOTX64.EFI BOOTIA32.EFI" ;;
    aarch64)     EFI_BINS="BOOTAA64.EFI" ;;
    *) echo "unsupported KARCH: $KARCH" >&2; exit 1 ;;
esac

ESP_START=2048
ESP_SECTORS=$((64 * 1024 * 2))
BOOT_SECTORS=$((96 * 1024 * 2))
ROOT_SECTORS=$((32 * 1024 * 2))

BOOT_START=$((ESP_START + ESP_SECTORS))
ROOT_START=$((BOOT_START + BOOT_SECTORS))
TOTAL=$((ROOT_START + ROOT_SECTORS + 64))

rm -f "$IMAGE"
truncate -s $((TOTAL * 512)) "$IMAGE"

sgdisk -o \
    -n 1:${ESP_START}:$((ESP_START + ESP_SECTORS - 1)) -t 1:EF00 -c 1:EFI \
    -n 2:${BOOT_START}:$((BOOT_START + BOOT_SECTORS - 1)) -t 2:8300 -c 2:boot \
    -n 3:${ROOT_START}:$((ROOT_START + ROOT_SECTORS - 1)) -t 3:8300 -c 3:root \
    "$IMAGE" > /dev/null

# mkfs.fat cannot create a filesystem at an offset, so build it separately.
ESP_TMP=$(mktemp)
truncate -s $((ESP_SECTORS * 512)) "$ESP_TMP"
mkfs.fat -F32 -n EFI "$ESP_TMP" > /dev/null
dd if="$ESP_TMP" of="$IMAGE" bs=512 seek=$ESP_START conv=notrunc status=none
rm -f "$ESP_TMP"

ESP_OFF=$((ESP_START * 512))
mmd -i "$IMAGE@@$ESP_OFF" ::EFI ::EFI/BOOT ::boot
for efi in $EFI_BINS; do
    mcopy -i "$IMAGE@@$ESP_OFF" "$LIMINE_DIR/$efi" "::EFI/BOOT/$efi"
done
mcopy -i "$IMAGE@@$ESP_OFF" "$LIMINE_CONF" ::limine.conf
mcopy -i "$IMAGE@@$ESP_OFF" "$KERNEL" ::boot/kernel

BOOT_CONTENT=$(mktemp -d)
mkdir -p "$BOOT_CONTENT/bin"
cp -R "assets/$KARCH/." "$BOOT_CONTENT/bin/"
cp "assets/$KARCH/init" "$BOOT_CONTENT/init"
mke2fs -q -t ext2 -F -L boot -b 4096 \
    -E offset=$((BOOT_START * 512)) -d "$BOOT_CONTENT" \
    "$IMAGE" $((BOOT_SECTORS / 8))
rm -rf "$BOOT_CONTENT"

ROOT_CONTENT=$(mktemp -d)
echo "Hello, World" > "$ROOT_CONTENT/helloworld.txt"
cp assets/doom1.wad "$ROOT_CONTENT/"
mke2fs -q -t ext2 -F -L root -b 4096 \
    -E offset=$((ROOT_START * 512)) -d "$ROOT_CONTENT" \
    "$IMAGE" $((ROOT_SECTORS / 8))
rm -rf "$ROOT_CONTENT"
