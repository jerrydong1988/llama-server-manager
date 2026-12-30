export const validPort = (port: number) => Number.isInteger(port) && port >= 1 && port <= 65535
