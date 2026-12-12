cask "opensui" do
  # Repository template only (zero-filled placeholders intentionally fail verification).
  # Render real-checksum Formula/opensui.rb and Casks/opensui.rb from SHA256SUMS.txt with:
  #   python3 scripts/release/render_homebrew.py --version 0.3.0 --checksums path/to/SHA256SUMS.txt --out-dir dist/homebrew

  arch arm: "aarch64", intel: "x86_64"

  version "0.3.0"
  sha256 arm:   "0000000000000000000000000000000000000000000000000000000000000000", # aarch64-apple-darwin placeholder
         intel: "0000000000000000000000000000000000000000000000000000000000000000" # x86_64-apple-darwin placeholder

  url "https://github.com/nexus-tech-th/opensui/releases/download/v#{version}/opensui-desktop-v#{version}-#{arch}-apple-darwin.dmg"
  name "OpenSUI"
  desc "Open, secure control plane for persistent autonomous software organizations"
  homepage "https://github.com/nexus-tech-th/opensui"

  app "OpenSUI.app"

  zap trash: [
    "~/Library/Application Support/dev.opensui.desktop",
    "~/Library/Caches/dev.opensui.desktop",
    "~/Library/HTTPStorages/dev.opensui.desktop",
    "~/Library/Preferences/dev.opensui.desktop.plist",
    "~/Library/Saved Application State/dev.opensui.desktop.savedState",
    "~/Library/WebKit/dev.opensui.desktop",
  ]

  caveats <<~EOS
    OpenSUI Desktop is an unsigned alpha release. macOS Gatekeeper may require
    right-clicking OpenSUI.app and choosing Open on first launch after verifying
    the release SHA-256 checksum against SHA256SUMS.txt.

    OpenSUI Desktop bundles the opensui sidecar and automatically attaches to a
    running daemon on http://127.0.0.1:4310 or starts the bundled sidecar on
    demand. For an optional separately managed persistent CLI daemon:
      brew install nexus-tech-th/tap/opensui
      brew services start opensui
  EOS
end
