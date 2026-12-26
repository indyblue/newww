const { app, BrowserWindow } = require('newww');
app.whenReady().then(() => new BrowserWindow({ width: 400, height: 300, useContentSize: true, show: false }).loadFile('index.html'));
