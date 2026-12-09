# pragma.component-editor

**pragma.component-editor** is the editor library of the pragma ecosystem: the editor model
(selection, commands with undo and redo, play / pause / step), its panels (viewport, hierarchy,
inspector, log, stats) and tools (viewport camera, gizmos, picking), built on
[pragma.component-runtime](https://github.com/razedproduction/pragma.component-runtime) and
[pragma.component-ui](https://github.com/razedproduction/pragma.component-ui).

It is a **library, not the engine**. The editor program (`pragma-editor`) is assembled in
**pragma.engine**, which owns the integration of every component (DECISIONS #1).

## Status

**0.0.1: planning (M0).** The first milestone is the editor slice of the engine's
editor-first plan (pragma.engine `docs/roadmap.md`, stage E3). See the [roadmap](docs/roadmap.md).

## Place in the stack

```
pragma.engine                 pragma-editor: the app, integration modules, the viewport contract
pragma_editor                 <- this repository: model, commands, panels, tools
pragma_ui (immediate facade)  widgets, tree, property grid, docking
pragma_runtime                App, modules, transforms, scenes, the type registry
pragma_ecs, pragma_core
```

## Design

- [Roadmap](docs/roadmap.md)
- [Decision log](DECISIONS.md)

## License

[MIT](LICENSE) © 2026 razed
