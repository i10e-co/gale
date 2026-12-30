import * as fs from "fs";
import * as path from "path";
import { commands, ExtensionContext, window, workspace } from "vscode";
import { LanguageClient, LanguageClientOptions, ServerOptions } from "vscode-languageclient/node";

let client: LanguageClient | undefined;

/** Finds the gale-lsp binary. The README lists the search order. */
function findServer(context: ExtensionContext): string {
  const configured = workspace.getConfiguration("gale").get<string>("server.path");
  if (configured) {
    return configured;
  }
  const exe = process.platform === "win32" ? "gale-lsp.exe" : "gale-lsp";
  const candidates: string[] = [];
  for (const folder of workspace.workspaceFolders ?? []) {
    candidates.push(path.join(folder.uri.fsPath, "target", "debug", exe));
    candidates.push(path.join(folder.uri.fsPath, "target", "release", exe));
  }
  candidates.push(path.join(context.extensionPath, "server", exe));
  return candidates.find((p) => fs.existsSync(p)) ?? exe;
}

async function start(context: ExtensionContext): Promise<void> {
  const command = findServer(context);
  const serverOptions: ServerOptions = { run: { command }, debug: { command } };
  const clientOptions: LanguageClientOptions = {
    documentSelector: [{ scheme: "file", language: "gale" }],
  };
  client = new LanguageClient("gale", "Gale Language Server", serverOptions, clientOptions);
  try {
    await client.start();
  } catch (err) {
    client = undefined;
    window.showErrorMessage(
      `Gale: cannot start the language server at "${command}". ` +
        `Build it with "cargo build -p language-server", or set "gale.server.path". (${err})`,
    );
  }
}

export async function activate(context: ExtensionContext): Promise<void> {
  context.subscriptions.push(
    commands.registerCommand("gale.restartServer", async () => {
      await client?.stop();
      await start(context);
    }),
  );
  await start(context);
}

export function deactivate(): Thenable<void> | undefined {
  return client?.stop();
}
