# petites-taches

Gestionnaire de tâches en ligne de commande (Node.js, sans dépendance). Les tâches sont
lues dans `data/tasks.json` (ou le fichier indiqué par la variable `TASKS_FILE`).

```
node cli.js list             toutes les tâches
node cli.js list --done      les tâches terminées
node cli.js list --pending   les tâches à faire
node cli.js --help           l'aide
```

Tests : `node test.js`.
