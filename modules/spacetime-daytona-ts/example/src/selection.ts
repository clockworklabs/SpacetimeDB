type Run = { sandboxId: bigint; requestKey: string; code: string };

export class RunSelection {
  selected?: bigint;
  private pending?: Run;

  reset() {
    this.selected = undefined;
    this.pending = undefined;
  }

  async submit(
    sandboxId: bigint,
    code: string,
    run: (args: Run) => Promise<bigint>
  ) {
    if (this.pending?.sandboxId !== sandboxId || this.pending.code !== code) {
      this.pending = { sandboxId, code, requestKey: crypto.randomUUID() };
    }
    try {
      this.selected = await run(this.pending);
      this.pending = undefined;
    } catch (error) {
      // The subscription can confirm the command before the reply is lost.
      if (this.pending) throw error;
    }
  }

  confirm(row: { id: bigint; sandboxId: bigint; requestKey: string }) {
    if (
      row.sandboxId !== this.pending?.sandboxId ||
      row.requestKey !== this.pending.requestKey
    )
      return false;
    this.selected = row.id;
    this.pending = undefined;
    return true;
  }
}
