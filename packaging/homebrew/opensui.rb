class Opensui < Formula
  desc "Open, secure control plane for persistent autonomous software organizations"
  homepage "https://github.com/nexus-tech-th/opensui"
  version "0.2.1"
  license "MIT"

  # Repository template only (zero-filled placeholders intentionally fail verification).
  # Render real-checksum Formula/opensui.rb and Casks/opensui.rb from SHA256SUMS.txt with:
  #   python3 scripts/release/render_homebrew.py --version 0.2.1 --checksums path/to/SHA256SUMS.txt --out-dir dist/homebrew

  on_macos do
    on_arm do
      url "https://github.com/nexus-tech-th/opensui/releases/download/v#{version}/opensui-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000" # aarch64-apple-darwin placeholder
    end

    on_intel do
      url "https://github.com/nexus-tech-th/opensui/releases/download/v#{version}/opensui-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000" # x86_64-apple-darwin placeholder
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/nexus-tech-th/opensui/releases/download/v#{version}/opensui-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000" # aarch64-unknown-linux-gnu placeholder
    end

    on_intel do
      url "https://github.com/nexus-tech-th/opensui/releases/download/v#{version}/opensui-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000" # x86_64-unknown-linux-gnu placeholder
    end
  end

  depends_on "git"

  def install
    bin.install "opensui"
  end

  service do
    run [opt_bin/"opensui", "serve", "--bind", "127.0.0.1:4310"]
    keep_alive true
    log_path var/"log/opensui.log"
    error_log_path var/"log/opensui.log"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/opensui --version")
  end
end
