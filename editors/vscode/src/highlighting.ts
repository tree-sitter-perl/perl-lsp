import * as vscode from "vscode";

const CARAVAN = "mithaldu.perl-syntax-caravan";
const OFFERED = "offeredCaravan";

/**
 * Offer Perl Syntax Caravan, whose grammar reads Perl that VS Code's own
 * misreads, once per user.
 *
 * An offer and not an `extensionPack` entry: VS Code uninstalls a pack's
 * members with it, and drops the pack itself when a member fails to download.
 */
export async function offerCaravan(context: vscode.ExtensionContext) {
  if (
    vscode.extensions.getExtension(CARAVAN) ||
    context.globalState.get(OFFERED)
  ) {
    return;
  }
  // Recorded before asking: a notification nobody answers never resolves.
  await context.globalState.update(OFFERED, true);

  const choice = await vscode.window.showInformationMessage(
    "Install Perl Syntax Caravan for more accurate Perl highlighting? perl-lsp works with or without it.",
    "Install",
    "No Thanks"
  );
  if (choice !== "Install") {
    return;
  }
  try {
    await vscode.commands.executeCommand(
      "workbench.extensions.installExtension",
      CARAVAN
    );
  } catch (err: any) {
    // VS Code asks whether to trust a new publisher; backing out there is a no.
    if (err.message === "Canceled") {
      return;
    }
    // They said yes, so ask again next time.
    await context.globalState.update(OFFERED, undefined);
    vscode.window.showErrorMessage(
      `perl-lsp: could not install Perl Syntax Caravan: ${err.message}`
    );
  }
}
