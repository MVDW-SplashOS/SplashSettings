//! A computer in a directory, for the tests: a /sys tree with an onboard
//! and an HDMI sound card, a graphics card, a disk controller, a webcam with
//! a microphone, a USB stick, a Wi-Fi stick, a headset, a built-in keyboard.

use std::path::Path;

pub fn put(root: &Path, dir: &str, files: &[(&str, &str)]) {
    let d = root.join(dir);
    std::fs::create_dir_all(&d).unwrap();
    for (name, text) in files {
        std::fs::write(d.join(name), text).unwrap();
    }
}

fn link(root: &Path, to: &str, from: &str) {
    let from = root.join(from);
    std::fs::create_dir_all(from.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(root.join(to), from).unwrap();
}

pub fn pci(root: &Path, slot: &str, class: &str, ids: (&str, &str), driver: &str) {
    let dir = format!("sys/devices/pci0000:00/{slot}");
    put(root, &dir, &[("class", class), ("vendor", ids.0), ("device", ids.1), ("driver_override", "(null)\n")]);
    link(root, &dir, &format!("sys/bus/pci/devices/{slot}"));
    if !driver.is_empty() {
        put(root, &format!("sys/bus/pci/drivers/{driver}"), &[("unbind", "")]);
        link(root, &format!("sys/bus/pci/drivers/{driver}"), &format!("{dir}/driver"));
    }
}

/// `interfaces`: class, subclass, protocol
pub fn usb(root: &Path, port: &str, ids: (&str, &str), text: [&str; 3], interfaces: &[(&str, &str, &str)]) {
    let dir = format!("sys/devices/pci0000:00/0000:00:14.0/usb1/{port}");
    put(root, &dir, &[("idVendor", ids.0), ("idProduct", ids.1), ("bDeviceClass", "00"), ("manufacturer", text[0]), ("product", text[1]), ("serial", text[2]), ("authorized", "1")]);
    link(root, &dir, &format!("sys/bus/usb/devices/{port}"));
    for (n, (class, subclass, protocol)) in interfaces.iter().enumerate() {
        let i = format!("{dir}/{port}:1.{n}");
        put(root, &i, &[("bInterfaceClass", class), ("bInterfaceSubClass", subclass), ("bInterfaceProtocol", protocol), ("bInterfaceNumber", &format!("{n:02}")), ("authorized", "1")]);
        link(root, &i, &format!("sys/bus/usb/devices/{port}:1.{n}"));
        // vendor specific: no driver
        if *class != "ff" {
            put(root, "sys/bus/usb/drivers/some", &[]);
            link(root, "sys/bus/usb/drivers/some", &format!("{i}/driver"));
        }
    }
}

pub fn computer(root: &Path) {
    put(root, "sys/bus/pci", &[("drivers_probe", "")]);
    put(root, "sys/bus/usb", &[("drivers_probe", "")]);
    put(root, "proc", &[("cmdline", "root=/dev/sda3 quiet\n"), ("swaps", "Filename Type\n")]);
    put(root, "proc/self", &[("mountinfo", "22 1 0:20 / / rw shared:1 - bcachefs /dev/sda3:/dev/sdz1 rw\n30 22 8:33 / /run/media/x rw - vfat /dev/sdc1 rw\n")]);
    pci(root, "0000:00:1f.0", "0x060100", ("0x8086", "0x1c4a"), "lpc_ich");
    pci(root, "0000:00:1b.0", "0x040300", ("0x8086", "0x1c20"), "snd_hda_intel");
    pci(root, "0000:01:00.0", "0x030000", ("0x10de", "0x1c82"), "nouveau");
    pci(root, "0000:01:00.1", "0x040300", ("0x10de", "0x0fb9"), "snd_hda_intel");
    pci(root, "0000:00:1f.2", "0x010601", ("0x8086", "0x1c02"), "ahci");
    // the root hub
    put(root, "sys/devices/pci0000:00/0000:00:14.0/usb1", &[("idVendor", "1d6b"), ("idProduct", "0002"), ("bDeviceClass", "09")]);
    link(root, "sys/devices/pci0000:00/0000:00:14.0/usb1", "sys/bus/usb/devices/usb1");
    usb(root, "1-1", ("046d", "0825"), ["Logitech", "HD Webcam", "ABC/1"], &[("0e", "01", "00"), ("0e", "02", "00"), ("01", "01", "00"), ("01", "02", "00")]);
    usb(root, "1-2", ("0781", "5567"), ["SanDisk", "Cruzer", "77"], &[("08", "06", "50")]);
    put(root, "sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/host6/target6:0:0/6:0:0:0/block/sdc/sdc1", &[]);
    usb(root, "1-3", ("0bda", "8179"), ["Realtek", "802.11n NIC", ""], &[("ff", "ff", "ff")]);
    put(root, "sys/devices/pci0000:00/0000:00:14.0/usb1/1-3/1-3:1.0/net/wlan0", &[]);
    usb(root, "1-4", ("1b1c", "0a51"), ["Corsair", "Headset", ""], &[("01", "01", "00"), ("03", "00", "00"), ("ff", "00", "00")]);
    put(root, "sys/devices/platform/i8042/serio0/input/input0", &[("name", "AT Keyboard"), ("phys", "isa0060/serio0/input0"), ("inhibited", "0")]);
    link(root, "sys/devices/platform/i8042/serio0/input/input0", "sys/class/input/input0");
    put(root, "sys/devices/LNXPWRBN/input/input1", &[("name", "Power Button"), ("phys", "x"), ("inhibited", "0")]);
    link(root, "sys/devices/LNXPWRBN/input/input1", "sys/class/input/input1");
}

/// `udevadm info --export-db`
pub const UDEV: &str = "P: /devices/pci0000:00/0000:00:1b.0
E: ID_MODEL_FROM_DATABASE=6 Series HD Audio Controller
E: ID_VENDOR_FROM_DATABASE=Intel Corporation

P: /devices/pci0000:00/0000:01:00.1
E: ID_MODEL_FROM_DATABASE=GP107GL <HDMI> & Audio
E: ID_VENDOR_FROM_DATABASE=NVIDIA Corporation

P: /devices/platform/i8042/serio0/input/input0
E: ID_INPUT_KEYBOARD=1

P: /devices/LNXPWRBN/input/input1
E: ID_INPUT_KEY=1
";
