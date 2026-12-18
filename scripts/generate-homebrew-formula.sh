#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 5 ]; then
  echo "usage: $0 <version> <macos_arm64_sha256> <macos_x86_64_sha256> <linux_arm64_sha256> <linux_x86_64_sha256>" >&2
  exit 1
fi

version="$1"
mac_arm_sha="$2"
mac_intel_sha="$3"
linux_arm_sha="$4"
linux_intel_sha="$5"

cat <<EOF
class AgentQuestion < Formula
  desc "Asynchronous human-in-the-loop question queue, TUI, and agent extension"
  homepage "https://github.com/DerekStride/agent-question"
  version "${version}"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/DerekStride/agent-question/releases/download/v#{version}/agent-question-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "${mac_arm_sha}"
    end

    on_intel do
      url "https://github.com/DerekStride/agent-question/releases/download/v#{version}/agent-question-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "${mac_intel_sha}"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/DerekStride/agent-question/releases/download/v#{version}/agent-question-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "${linux_arm_sha}"
    end

    on_intel do
      url "https://github.com/DerekStride/agent-question/releases/download/v#{version}/agent-question-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "${linux_intel_sha}"
    end
  end

  def install
    bin.install "agent-question"
  end

  test do
    ENV["AGENT_QUESTION_DIR"] = (testpath/"state").to_s
    id = shell_output("#{bin}/agent-question ask --question 'Proceed?' --option yes --option no").strip
    assert_match(/\A[0-9A-HJKMNP-TV-Z]{26}\z/, id)
    answered = shell_output("#{bin}/agent-question answer #{id} --select yes --json")
    assert_match '"status":"answered"', answered
  end
end
EOF
