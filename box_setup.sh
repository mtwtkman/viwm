if [ ! -e "${HOME}/.cargo" ]; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- --default-toolchain none -y
  mkdir -p ${HOME}/.local/share/bash-completion/completions
  $HOMEv/.cargo/bin/rustup completions bash > ${HOME}/.local/share/bash-completion/completions/rustup
fi
