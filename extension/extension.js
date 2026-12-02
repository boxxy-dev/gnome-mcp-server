import Gio from 'gi://Gio';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {GnomeMcpBridgeService} from './lib/bridgeService.js';

const OBJECT_PATH = '/dev/boxxy/GnomeMcp/Bridge';
const STABLE_BUS_NAME = 'dev.boxxy.GnomeMcp.Bridge1';
const DEVEL_BUS_NAME = 'dev.boxxy.GnomeMcp.Bridge1.Devel';

export default class GnomeMcpBridgeExtension extends Extension {
    enable() {
        this._service = new GnomeMcpBridgeService();
        this._service.export(Gio.DBus.session, OBJECT_PATH);

        this._ownerIds = [
            Gio.bus_own_name_on_connection(
                Gio.DBus.session,
                STABLE_BUS_NAME,
                Gio.BusNameOwnerFlags.NONE,
                null,
                null
            ),
            Gio.bus_own_name_on_connection(
                Gio.DBus.session,
                DEVEL_BUS_NAME,
                Gio.BusNameOwnerFlags.NONE,
                null,
                null
            ),
        ];
    }

    disable() {
        if (this._ownerIds) {
            for (const id of this._ownerIds)
                Gio.bus_unown_name(id);
            this._ownerIds = null;
        }
        if (this._service) {
            this._service.unexport();
            this._service = null;
        }
    }
}
