FROM devkitpro/devkita64:20260219

ENV DEBIAN_FRONTEND=noninteractive

# Add the public Ounce (Nintendo Switch 2) pacman repository and install
# libounce + ouncevk alongside the devkitPro Switch libraries/tools.
RUN set -eux; \
    curl -fsSL https://pkg.ouncebrew.org/ounce.gpg -o /tmp/ounce.gpg; \
    dkp-pacman-key --add /tmp/ounce.gpg; \
    dkp-pacman-key --lsign-key DFEAE7FA965D1E6C0D41D4D75DB9FDBFA4A4DE29; \
    rm -f /tmp/ounce.gpg; \
    printf '\n[ounce]\nServer = https://pkg.ouncebrew.org\n' >> /opt/devkitpro/pacman/etc/pacman.conf; \
    dkp-pacman -Sy --noconfirm --needed libounce ouncevk switch-libzstd switch-tools; \
    dkp-pacman -Scc --noconfirm

# Install Rust (minimal profile) + bare-metal AArch64 target so contributors
# can also run fully self-contained builds with Docker alone (--docker-only).
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:/opt/devkitpro/tools/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

RUN set -eux; \
    curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable --target aarch64-unknown-none; \
    chmod -R a+rX /usr/local/rustup /usr/local/cargo; \
    rustc --version; \
    cargo --version

RUN git config --system --add safe.directory '*'

WORKDIR /work
