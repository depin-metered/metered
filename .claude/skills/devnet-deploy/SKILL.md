---
name: devnet-deploy
description: Build and deploy the Metered program to Solana devnet, then record the program id.
disable-model-invocation: true
---

Deploy the Metered program to **devnet only**.

1. Confirm `solana config get` shows a devnet RPC URL. If it shows mainnet or anything unexpected, stop.
2. Run the full test suite (`cargo build-sbf ... && cargo test -p metered`). Stop if anything fails.
3. Run the `solana-security-reviewer` subagent on changes since the last deploy (`git diff deploy/devnet-last..HEAD` if that tag exists). Stop on any critical or high finding.
4. Show me the deployer address and balance (`solana address`, `solana balance`), and the exact deploy command. **Wait for my OK.**
5. Deploy: `solana program deploy target/deploy/metered.so --program-id <keypair path from METERED_PROGRAM_KEYPAIR> --url devnet`.
6. Record the program id and date in `docs/deployments.md`. Remind me to update the id in the slides.

Never print keypair file contents.
