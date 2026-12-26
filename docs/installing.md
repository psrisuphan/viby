# Installing Viby

Download Viby only from
[GitHub Releases](https://github.com/psrisuphan/viby/releases).

Viby's installers are not signed with an Apple or Windows certificate, so your
system can't confirm who made them and will warn you the first time. Check the
download first, then follow the steps for your system. If you'd rather not
bypass the warning, you can
[build Viby yourself](../README.md#getting-started).

## Check the download

Each release includes a `SHA256SUMS` file per system. Compute the hash of your
download and compare it with the matching line in that file:

- macOS: `shasum -a 256 <file>`
- Windows (PowerShell): `Get-FileHash -Algorithm SHA256 <file>`
- Linux: `sha256sum <file>`

If they differ, delete the file and don't open it. A match means the download
is intact. It doesn't prove who published it.

## macOS

The DMG is for Macs with Apple silicon. There is no Intel build.

1. Open the DMG and copy Viby to Applications.
2. Open Viby. macOS says it can't check the app. Close the message without
   moving Viby to the Trash.
3. Open **System Settings → Privacy & Security**, scroll down and click
   **Open Anyway** next to the message about Viby.
4. Confirm that you want to open it.

You only need to do this once per installed version. Apple describes the same
steps in [Safely open apps on your Mac](https://support.apple.com/en-us/102445).
Don't turn Gatekeeper off for the whole system.

## Windows

Use either the setup EXE or the MSI. You don't need both.

1. Run the installer. If Microsoft Defender SmartScreen says it protected your
   PC, select **More info**.
2. Check that the file name is the one you downloaded, then select
   **Run anyway**.

The publisher is shown as unknown. If Smart App Control is on, Windows may
block the installer with no way to continue. Don't turn it off just for Viby.

## Linux

Install the DEB or RPM with your package manager, or make the AppImage
executable and run it. The packages are not signed, so your package manager may
ask you to confirm.
