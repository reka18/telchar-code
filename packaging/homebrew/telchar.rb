# Homebrew formula for Telchar, installing the prebuilt release binaries.
#
# This is a template: scripts/update-homebrew.sh fills in the version and the
# sha256 of each tarball from a release's SHA256SUMS. Copy the result to
# Formula/telchar.rb in a tap repository (see RELEASING.md).
class Telchar < Formula
  desc "Terminal coding agent, fully local and careful with your machine"
  homepage "https://github.com/reka18/telchar-code"
  version "@VERSION@"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/reka18/telchar-code/releases/download/v#{version}/telchar-#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "@SHA256_AARCH64_APPLE_DARWIN@"
    end
    on_intel do
      url "https://github.com/reka18/telchar-code/releases/download/v#{version}/telchar-#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "@SHA256_X86_64_APPLE_DARWIN@"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/reka18/telchar-code/releases/download/v#{version}/telchar-#{version}-aarch64-unknown-linux-musl.tar.gz"
      sha256 "@SHA256_AARCH64_UNKNOWN_LINUX_MUSL@"
    end
    on_intel do
      url "https://github.com/reka18/telchar-code/releases/download/v#{version}/telchar-#{version}-x86_64-unknown-linux-musl.tar.gz"
      sha256 "@SHA256_X86_64_UNKNOWN_LINUX_MUSL@"
    end
  end

  def install
    bin.install "telchar"
    # Telchar's own tmux for background sessions (D92), beside it.
    (libexec/"telchar").install "libexec/telchar/tmux"
  end

  # Another `telchar` outside Homebrew (on your PATH, or where install.sh
  # and cargo put it) would run instead of this one, or beside it: say
  # where, and the command that removes it, as install.sh and Telchar's own
  # notice do.
  def post_install
    # Only a warning: whatever goes wrong here never fails the install.
    begin
      paths = defined?(ORIGINAL_PATHS) ? ORIGINAL_PATHS.map(&:to_s) : ENV.fetch("PATH", "").split(File::PATH_SEPARATOR)
      home = begin
        Dir.home
      rescue StandardError
        nil
      end
      dirs = paths
      dirs += ["#{home}/.local/bin", "#{home}/.cargo/bin"] if home
      dirs += ["/usr/local/bin", "/usr/bin"]
      # The files dpkg lists for the telchar package, links resolved (so
      # usrmerge's /bin and /usr/bin match).
      apt = Dir.glob(["/var/lib/dpkg/info/telchar.list", "/var/lib/dpkg/info/telchar:*.list"]).flat_map do |list|
        File.read(list).scrub.lines.map do |l|
          File.realpath(l.chomp)
        rescue StandardError
          l.chomp
        end
      end
      seen = []
      dirs.map { |d| d.dup.force_encoding("UTF-8").scrub }.uniq.each do |dir|
        next if dir.empty?

        path = File.join(dir, "telchar")
        next if !File.file?(path) || !File.executable?(path)

        real = begin
          File.realpath(path)
        rescue StandardError
          path
        end
        next if seen.include?(real) || real.include?("/Cellar/telchar/")

        seen << real
        remove = if home && File.dirname(path) == "#{home}/.cargo/bin"
          "cargo uninstall telchar"
        elsif apt.include?(real) || apt.include?(path)
          "sudo apt remove telchar"
        else
          "rm #{path.shellescape}"
        end
        opoo <<~EOS
          Telchar is also installed at #{path}, outside Homebrew.
          Keep one: to remove that copy, run: #{remove}
          Or keep it and remove this one: brew uninstall reka18/tap/telchar
        EOS
      end
    rescue StandardError => e
      opoo "Couldn't look for other Telchar installs: #{e.message}"
    end
  end

  # The banner every installer shows (packaging/banner.txt, without the
  # Enter prompt: Homebrew shows caveats after it has finished), then how
  # to give GNU screen and tmux full color (packaging/color-tip.txt, D83).
  def caveats
    <<~EOS
      ╔════════════════════════════════════════════════════════════╗
      ║                                                            ║
      ║   ⚒︎  Telchar Code forged successfully                      ║
      ║                                                            ║
      ║  ████████╗███████╗██╗      ██████╗██╗  ██╗ █████╗ ██████╗  ║
      ║  ╚══██╔══╝██╔════╝██║     ██╔════╝██║  ██║██╔══██╗██╔══██╗ ║
      ║     ██║   █████╗  ██║     ██║     ███████║███████║██████╔╝ ║
      ║     ██║   ██╔══╝  ██║     ██║     ██╔══██║██╔══██║██╔══██╗ ║
      ║     ██║   ███████╗███████╗╚██████╗██║  ██║██║  ██║██║  ██║ ║
      ║     ╚═╝   ╚══════╝╚══════╝ ╚═════╝╚═╝  ╚═╝╚═╝  ╚═╝╚═╝  ╚═╝ ║
      ║                                                            ║
      ║               ██████╗ ██████╗ ██████╗ ███████╗             ║
      ║              ██╔════╝██╔═══██╗██╔══██╗██╔════╝             ║
      ║              ██║     ██║   ██║██║  ██║█████╗               ║
      ║              ██║     ██║   ██║██║  ██║██╔══╝               ║
      ║              ╚██████╗╚██████╔╝██████╔╝███████╗             ║
      ║               ╚═════╝ ╚═════╝ ╚═════╝ ╚══════╝             ║
      ║                                                            ║
      ║       🔥 Golden fire → mithril code. Ready to forge.       ║
      ║                                                            ║
      ║                                                            ║
      ║                                                            ║
      ╚════════════════════════════════════════════════════════════╝

      Using GNU screen or tmux? For full color, run once:
        screen:  echo 'truecolor on' >> ~/.screenrc
        tmux:    echo "set -as terminal-features ',*:RGB'" >> ~/.tmux.conf
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/telchar --version")
  end
end
