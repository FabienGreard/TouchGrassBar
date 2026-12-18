function RecoveryInstructions({ className = "text-[10px] leading-4" }: { className?: string }) {
  return (
    <p className={`m-0 text-sheet-muted contrast-more:text-sheet-ink ${className}`}>
      Save your TouchGrass ID and Recovery Key in a password manager you can open on another
      computer. If you lose the key and all trusted computers, you cannot recover this Profile.
    </p>
  );
}

export { RecoveryInstructions };
