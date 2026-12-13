include config.mk

# Nuke built-in rules and variables.
MAKEFLAGS += -rR
.SUFFIXES:

override QEMUFLAGS := -m $(MEMORY) -global virtio-mmio.force-legacy=false
override IMAGE_NAME := XunilOS-$(KARCH)

.PHONY: all
all: $(IMAGE_NAME).img

.PHONY: run
run: $(IMAGE_NAME).img run-$(KARCH)

.PHONY: debug
debug: $(IMAGE_NAME).img debug-$(KARCH)

.PHONY: run-x86_64
run-x86_64: edk2-ovmf $(IMAGE_NAME).img
	qemu-system-$(KARCH) \
		-M q35 \
		-serial stdio \
		-drive if=pflash,unit=0,format=raw,file=edk2-ovmf/ovmf-code-$(KARCH).fd,readonly=on \
		-accel kvm \
		-device nec-usb-xhci,id=usb0 \
		-drive if=none,id=live0,format=raw,file=$(IMAGE_NAME).img \
		-device usb-storage,bus=usb0.0,drive=live0 \
		$(QEMUFLAGS)

.PHONY: debug-x86_64
debug-x86_64: edk2-ovmf $(IMAGE_NAME).img
	qemu-system-$(KARCH) \
		-M q35 \
		-serial stdio \
		-drive if=pflash,unit=0,format=raw,file=edk2-ovmf/ovmf-code-$(KARCH).fd,readonly=on \
		-accel kvm \
		-device nec-usb-xhci,id=usb0 \
		-drive if=none,id=live0,format=raw,file=$(IMAGE_NAME).img \
		-device usb-storage,bus=usb0.0,drive=live0 \
		-d in_asm,int,mmu -D /tmp/qemu_trace.log 2>/dev/null \
		$(QEMUFLAGS)

.PHONY: run-aarch64
run-aarch64: edk2-ovmf $(IMAGE_NAME).img
	qemu-system-$(KARCH) \
		-M virt,gic-version=2,secure=off \
		-cpu cortex-a72 \
		-device ramfb \
		-device qemu-xhci \
		-device usb-kbd \
		-device usb-mouse \
		-device virtio-keyboard-device \
		-device virtio-mouse-device \
		-serial stdio \
		-drive if=pflash,unit=0,format=raw,file=edk2-ovmf/ovmf-code-$(KARCH).fd,readonly=on \
		-drive if=none,id=d0,format=raw,file=$(IMAGE_NAME).img \
		-device virtio-blk-device,drive=d0 \
		-semihosting-config enable=on,target=native \
		$(QEMUFLAGS)

.PHONY: debug-aarch64
debug-aarch64: edk2-ovmf $(IMAGE_NAME).img
	qemu-system-$(KARCH) \
		-M virt,gic-version=2,secure=off \
		-cpu cortex-a72 \
		-device ramfb \
		-device qemu-xhci \
		-device usb-kbd \
		-device usb-mouse \
		-device virtio-keyboard-device \
		-device virtio-mouse-device \
		-serial stdio \
		-drive if=pflash,unit=0,format=raw,file=edk2-ovmf/ovmf-code-$(KARCH).fd,readonly=on \
		-drive if=none,id=d0,format=raw,file=$(IMAGE_NAME).img \
		-device virtio-blk-device,drive=d0 \
		-semihosting-config enable=on,target=native \
		-d in_asm,int,mmu -D /tmp/qemu_trace.log 2>/dev/null \
		$(QEMUFLAGS)

edk2-ovmf:
		curl -L https://github.com/osdev0/edk2-ovmf-nightly/releases/latest/download/edk2-ovmf.tar.gz | gunzip | tar -xf -

limine/limine:
	rm -rf limine
	git clone https://github.com/limine-bootloader/limine.git --branch=v11.x-binary --depth=1
	$(MAKE) -C limine

.PHONY: kernel
kernel:
	$(MAKE) -C kernel

$(IMAGE_NAME).img: limine/limine kernel
	KARCH=$(KARCH) IMAGE=$(IMAGE_NAME).img KERNEL=kernel/kernel \
	LIMINE_DIR=limine LIMINE_CONF=limine.conf ./make_image.sh

disk.img: assets/doom1.wad $(wildcard assets/$(KARCH)/*)
	./make_disk.sh

.PHONY: clean
clean:
	$(MAKE) -C kernel clean
	rm -f $(IMAGE_NAME).img

.PHONY: distclean
distclean: clean
	$(MAKE) -C kernel distclean
	rm -rf limine ovmf
