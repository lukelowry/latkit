import path from 'node:path';
import type { Plugin } from 'vite';

// Resolve re-exports and overloads once, outside the browser.
export function reference(): Plugin {
  const id = 'virtual:latkit-reference';
  return {
    name: 'lab-reference',
    resolveId(source) {
      if (source === id) return '\0' + id;
    },
    async load(source) {
      if (source !== '\0' + id) return;
      const ts = await import('typescript');
      const entry = path.resolve('node_modules/latkit/dist/index.d.ts');
      const program = ts.createProgram([entry], {
        noLib: true,
        types: [],
        module: ts.ModuleKind.ESNext,
        moduleResolution: ts.ModuleResolutionKind.Bundler,
      });
      const checker = program.getTypeChecker();
      const root = checker.getSymbolAtLocation(program.getSourceFile(entry)!)!;
      const items = checker.getExportsOfModule(root).map((symbol) => {
        const target =
          symbol.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(symbol) : symbol;
        const declarations = target.getDeclarations() ?? [];
        const file = declarations[0]!.getSourceFile().fileName;
        this.addWatchFile(file);
        return {
          name: symbol.name,
          module: path.basename(file, '.d.ts'),
          source: declarations
            .map((node) =>
              ts.isVariableDeclaration(node) ? node.parent.parent.getText() : node.getText(),
            )
            .join('\n'),
        };
      });
      return 'export default ' + JSON.stringify(items);
    },
  };
}
